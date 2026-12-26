use super::*;
use crate::store::Store;
use cairn_contracts::{FailureOrigin, NoticeCode, SpeedNotice, TimelineNotice, TimelineState};
use rusqlite::Connection;

const SEED_EVENTS: &str = include_str!("../../tests/fixtures/timeline-seed-events.json");

const CODEX: &str = "00000000-0000-4000-8000-0000000000a1";
const CLAUDE: &str = "00000000-0000-4000-8000-0000000000a2";
const OPENCODE: &str = "00000000-0000-4000-8000-0000000000a3";
const ACTIVITY: &str = "00000000-0000-4000-8000-0000000000a4";

async fn seeded_store(root: &std::path::Path) -> Store {
    let store = Store::open(root).unwrap();
    let seed: Value = serde_json::from_str(SEED_EVENTS).unwrap();
    store
        .transaction(move |db| {
            for run in seed["runs"].as_array().unwrap() {
                let mut run = run.clone();
                let chat_id = run["id"].as_str().unwrap().to_owned();
                if let Some(map) = run.as_object_mut() {
                    map.remove("id");
                    map.remove("taskId");
                    map.insert("chatId".into(), serde_json::Value::String(chat_id.clone()));
                }
                db.save_conversation_boundary(&serde_json::json!({ "id": chat_id }))?;
                let state: cairn_contracts::ExecutionState = serde_json::from_value(run)?;
                db.admit_run(&state, None, &serde_json::json!({}))?;
            }
            for event in seed["events"].as_array().unwrap() {
                let run = event["runId"].as_str().unwrap();
                let created_at = event["createdAt"].as_i64().unwrap();
                let kind = EventKind::from_adapter(event["type"].as_str().unwrap());
                let text = event["text"].as_str().unwrap();
                let payload = (!event["payload"].is_null()).then(|| &event["payload"]);
                db.event_at(run, &kind, text, payload, created_at)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    store
}

async fn cards(store: &Store, run: &str) -> Vec<TimelineEntry> {
    let run = run.to_owned();
    store.read(move |db| window(db, &run, 0)).await.unwrap()
}

#[tokio::test]
async fn replay_discards_reset_timestamps_outside_the_wire_range() {
    use serde_json::json;
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    for (kind, payload) in [
        (
            EventKind::ProviderLimit,
            json!({"status": "rejected", "resetsAt": 10_000_000_000_000_000_i64}),
        ),
        (
            EventKind::TurnFailed,
            json!({"error": {"message": "You've hit your usage limit. Try again later.", "resetsAt": -1}}),
        ),
        (EventKind::EngineRetry, json!({"delayMs": u64::MAX})),
    ] {
        store.event(CODEX, &kind, "", Some(payload)).await.unwrap();
    }
    let live = cards(&store, CODEX).await;
    assert!(live.iter().any(|card| matches!(&card.content,
        TimelineContent::Notice { notice } if notice.usage_limit.as_ref().is_some_and(|limit| limit.resets_at.is_none())
    )));
    assert!(live.iter().any(|card| matches!(&card.content,
        TimelineContent::Notice { notice } if notice.quota.as_ref().is_some_and(|quota| quota.resets_at.is_none())
    )));
    assert!(live.iter().any(|card| matches!(&card.content,
        TimelineContent::Notice { notice } if notice.engine_retry.as_ref().is_some_and(|retry| retry.delay_ms.is_none())
    )));
    assert!(
        live.iter()
            .filter_map(|card| match &card.content {
                TimelineContent::Notice { notice } => notice.usage_limit.as_ref(),
                _ => None,
            })
            .all(|limit| limit
                .resets_at
                .is_none_or(|reset| (0..=9_007_199_254_740_991).contains(&reset)))
    );
}

#[tokio::test]
async fn ending_many_replies_does_not_amplify_a_small_live_batch() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    let text = "x".repeat(16 * 1024);
    store
        .transaction(move |db| {
            for index in 0..40 {
                db.event(CODEX, &EventKind::ItemUpdated, "", Some(&serde_json::json!({
                "item": {"id": format!("stream-{index}"), "type": "agent_message", "text": text}
            })))?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let db = Connection::open(root.path().join("manager.db")).unwrap();
    let before: i64 = db
        .query_row(
            "SELECT max(id) FROM events WHERE chat_id=?",
            [CODEX],
            |row| row.get(0),
        )
        .unwrap();
    store
        .event(CODEX, &EventKind::TurnCompleted, "Done", None)
        .await
        .unwrap();
    let after: i64 = db
        .query_row(
            "SELECT max(id) FROM events WHERE chat_id=?",
            [CODEX],
            |row| row.get(0),
        )
        .unwrap();
    let mut cursor = (0, String::new());
    let mut received = std::collections::BTreeSet::new();
    loop {
        let (part, more) =
            changed_chunk(&Db(&db), CODEX, before, after, cursor.0, &cursor.1).unwrap();
        let size = serde_json::to_vec(&part).unwrap().len();
        assert!(
            size <= 256 * 1024,
            "one batch produced {size} bytes of cards"
        );
        for card in &part {
            assert!(received.insert(card.id.clone()));
        }
        if !more {
            break;
        }
        let last = part.last().unwrap();
        cursor = (last.revision, last.id.clone());
    }
    assert!(received.len() >= 40);
}

#[tokio::test]
async fn private_answer_marker_hides_live_payload_text() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    let marker = "Answered a private question.";
    let secret = "private answer that must stay hidden";
    let payload = serde_json::json!({"text": secret});
    store
        .event(CODEX, &EventKind::ChatUser, marker, Some(payload))
        .await
        .unwrap();
    let live = cards(&store, CODEX).await;
    assert_eq!(
        live.iter()
            .filter(|card| matches!(&card.content, TimelineContent::UserMessage { text, .. } if text == marker))
            .count(),
        1
    );
    assert!(!format!("{live:?}").contains(secret));
}

#[test]
fn unicode_change_cursor_accepts_the_same_card_id_limit_as_storage() {
    let mut input: cairn_contracts::ReadChatTimelineInput = serde_json::from_value(
        serde_json::json!({"chatId": CODEX, "changes": {"revision": 1, "id": "é".repeat(1024), "history": "v2:test"}}),
    )
    .unwrap();
    assert!(input.validate().is_ok());
    input.changes.as_mut().unwrap().id = Some("é".repeat(1025));
    assert!(input.validate().is_err());
}

#[test]
fn long_failure_reply_is_hidden_when_failure_arrives_after_reply() {
    let failure = "long failure ".repeat(500);
    let cards = replay(&[
        (EventKind::ChatUser, "Go", Value::Null),
        (EventKind::TurnStarted, "", Value::Null),
        (
            EventKind::ItemCompleted,
            "",
            serde_json::json!({"item": {"id": "a", "type": "agent_message", "text": failure}}),
        ),
        (
            EventKind::TurnFailed,
            &failure,
            serde_json::json!({"error": {"message": failure}}),
        ),
    ]);
    assert!(cards.iter().any(|card| matches!(
        &card.content,
        TimelineContent::AgentMessage { echo: true, .. }
    )));
}

#[tokio::test]
async fn long_engine_item_ids_survive_live_updates() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    let first = "é".repeat(1100);
    let second = format!("{first}b");
    for id in [&first, &second] {
        let payload =
            serde_json::json!({"item": {"id": id, "type": "agent_message", "text": "Before"}});
        store
            .event(CODEX, &EventKind::ItemUpdated, "Before", Some(payload))
            .await
            .unwrap();
    }
    let old = cards(&store, CODEX).await;
    let first_card = old.iter().find(|card| matches!(&card.content, TimelineContent::AgentMessage { item_id, .. } if item_id == &first)).unwrap();
    let second_card = old.iter().find(|card| matches!(&card.content, TimelineContent::AgentMessage { item_id, .. } if item_id == &second)).unwrap();
    assert_ne!(first_card.id, second_card.id);
    assert!(first_card.id.chars().count() <= 1024);
    let stable_id = first_card.id.clone();
    store.event(CODEX, &EventKind::ItemUpdated, "After", Some(serde_json::json!({"item": {"id": first, "type": "agent_message", "text": "After"}}))).await.unwrap();
    let updated = cards(&store, CODEX).await;
    assert!(updated.iter().any(|card| card.id == stable_id
        && matches!(&card.content, TimelineContent::AgentMessage { text, .. } if text == "After")));
}

#[tokio::test]
async fn checkpoint_keeps_no_failure_text_and_still_folds_truncated_reasons() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    let db = Connection::open(root.path().join("manager.db")).unwrap();
    let message = "private diagnostic with a long tail";
    store
        .event(
            CODEX,
            &EventKind::TurnFailed,
            message,
            Some(serde_json::json!({"error":{"message":message}})),
        )
        .await
        .unwrap();
    store
        .event(
            CODEX,
            &EventKind::TurnFailed,
            message,
            Some(serde_json::json!({"error":{"message":message}})),
        )
        .await
        .unwrap();
    let latest: i64 = db
        .query_row(
            "SELECT max(id) FROM events WHERE chat_id=?",
            [CODEX],
            |row| row.get(0),
        )
        .unwrap();
    let state: String = db
        .query_row(
            "SELECT state FROM timeline_state WHERE chat_id=?",
            [CODEX],
            |row| row.get(0),
        )
        .unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    let digest = crate::auth::hex_digest(message);
    let reason = state["failure"]["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|reason| reason["digest"] == digest)
        .unwrap();
    assert_eq!(reason["source"], latest);
    store
        .event(
            CODEX,
            &EventKind::Status,
            "failed",
            Some(serde_json::json!({"error":{"message":"private diagnostic"}})),
        )
        .await
        .unwrap();
    let checkpoint: String = db
        .query_row(
            "SELECT state FROM timeline_state WHERE chat_id=?",
            [CODEX],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!checkpoint.contains("private diagnostic"));
    let entries = cards(&store, CODEX).await;
    let matching: Vec<_> = entries
        .iter()
        .filter_map(|card| match &card.content {
            TimelineContent::Notice { notice }
                if notice
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.starts_with("private diagnostic")) =>
            {
                Some(notice)
            }
            _ => None,
        })
        .collect();
    assert_eq!(matching.iter().filter(|notice| notice.prominent).count(), 1);
}

fn notice(entry: &TimelineEntry) -> &TimelineNotice {
    match &entry.content {
        TimelineContent::Notice { notice } => notice,
        content => panic!("not a notice: {content:?}"),
    }
}

/// What a conversation shows: messages and prominent notices, in position order.
fn shown(cards: &[TimelineEntry]) -> Vec<String> {
    cards
        .iter()
        .filter_map(|card| match &card.content {
            TimelineContent::UserMessage { text, .. } => Some(format!("user: {text}")),
            TimelineContent::AgentMessage { echo: true, .. } => None,
            TimelineContent::AgentMessage {
                text, state, via, ..
            } => Some(format!(
                "agent{}: {text} ({state:?})",
                via.as_ref()
                    .map_or(String::new(), |via| format!(" via {via}"))
            )),
            TimelineContent::Notice { notice } if notice.prominent => Some(format!(
                "{:?} {:?}: {}",
                notice.code,
                notice.state,
                notice.detail.as_deref().unwrap_or_default()
            )),
            TimelineContent::Notice { .. } => None,
        })
        .collect()
}

#[tokio::test]
async fn seeded_events_build_the_expected_timeline() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    let db = Connection::open(root.path().join("manager.db")).unwrap();
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert!(
        !db.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );

    // The conversation reads as the clients used to fold it.
    let codex = cards(&store, CODEX).await;
    assert_eq!(
        shown(&codex),
        [
            "user: Fix the build",
            "agent: Looking at the build. Fixed. (Done)",
            "user: And the tests?",
            "agent via OpenRouter: Tests pass. (Done)",
            "user: Deploy it",
            "Failure Error: Rate limit exceeded",
        ]
    );
    let failure = codex
        .iter()
        .filter(|card| matches!(&card.content, TimelineContent::Notice { notice } if notice.code == NoticeCode::Failure))
        .collect::<Vec<_>>();
    // The first attempt's card announced the retry; the retried failure replaced it.
    assert_eq!(notice(failure[0]).retry.as_ref().unwrap().attempt, 1);
    assert!(!notice(failure[0]).prominent);
    assert_eq!(notice(failure[0]).origin, Some(FailureOrigin::Turn));
    let last = failure.iter().find(|card| notice(card).prominent).unwrap();
    assert_eq!(notice(last).retried, Some(1));
    assert_eq!(last.attempt, 1);
    // Reconnects recovered once work continued; a reused item ID is a new reply in its turn.
    let connections = codex
        .iter()
        .filter(|card| matches!(&card.content, TimelineContent::Notice { notice } if notice.code == NoticeCode::Connection))
        .collect::<Vec<_>>();
    assert_eq!(connections.len(), 2);
    assert!(
        connections
            .iter()
            .all(|card| notice(card).recovered && notice(card).state == TimelineState::Info)
    );
    let replies = codex
        .iter()
        .filter(|card| matches!(card.content, TimelineContent::AgentMessage { .. }))
        .map(|card| (card.id.as_str(), card.turn))
        .collect::<Vec<_>>();
    assert_eq!(
        replies,
        [("message:0:1:msg_1", 1), ("message:0:2:msg_1", 2)]
    );
    // Stderr that looks like protocol stays process output.
    let diagnostic = codex.last().unwrap();
    assert_eq!(notice(diagnostic).code, NoticeCode::Diagnostic);
    assert!(
        notice(diagnostic)
            .detail
            .as_deref()
            .unwrap()
            .starts_with("{\"type\":\"turn.completed\"}")
    );
    let TimelineContent::UserMessage { attachments, .. } = &codex
        .iter()
        .find(|card| card.id.starts_with("user:") && card.position > codex[0].position)
        .unwrap()
        .content
    else {
        unreachable!()
    };
    assert_eq!(attachments[0].name, "log.txt");

    let claude = cards(&store, CLAUDE).await;
    assert_eq!(
        shown(&claude),
        [
            "user: (private answer)",
            "Speed Info: ",
            "agent: Working on it (Done)",
            "EngineNotice Info: Context almost full",
            "RunStatus Stopped: ",
        ]
    );
    let speed = claude
        .iter()
        .find(|card| card.position == claude[0].position + 1);
    assert_eq!(notice(speed.unwrap()).speed, Some(SpeedNotice::Standard));
    let retries = claude
        .iter()
        .filter(|card| matches!(&card.content, TimelineContent::Notice { notice } if notice.code == NoticeCode::EngineRetry))
        .collect::<Vec<_>>();
    assert!(!notice(retries[0]).prominent && !notice(retries[0]).recovered);
    assert!(notice(retries[1]).recovered);
    // The limit belonged to the stopped execution; the adapter's stop echo is not a failure.
    let limit = claude
        .iter()
        .find(|card| notice_code(card) == Some(NoticeCode::UsageLimit))
        .unwrap();
    assert!(!notice(limit).prominent);
    let echo = claude
        .iter()
        .find(|card| notice_code(card) == Some(NoticeCode::Failure))
        .unwrap();
    assert!(!notice(echo).prominent);
    assert_eq!(
        notice(claude.last().unwrap()).status.as_deref(),
        Some("cancelled")
    );

    let opencode = cards(&store, OPENCODE).await;
    assert_eq!(
        shown(&opencode),
        [
            "agent: Partial (Done)",
            "Failure Error: controller lost",
            "RunStatus Stopped: ",
        ]
    );

    // Reopening leaves the projection untouched.
    drop(store);
    let projection: i64 = db
        .query_row("SELECT COUNT(*) FROM timeline_entries", [], |r| r.get(0))
        .unwrap();
    Store::open(root.path()).unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM timeline_entries", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        projection
    );
}

fn notice_code(card: &TimelineEntry) -> Option<NoticeCode> {
    match &card.content {
        TimelineContent::Notice { notice } => Some(notice.code),
        _ => None,
    }
}

/// The projection as stored, with the run identity normalized.
fn stored(db: &Connection, run: &str) -> Vec<(String, i64, i64, i64, String)> {
    db.prepare("SELECT id,position,revision,source,content FROM timeline_entries WHERE chat_id=? ORDER BY position,id")
        .unwrap()
        .query_map([run], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

fn normalize(mut cards: Vec<Card>) -> Vec<(String, i64, i64, i64, String)> {
    cards.sort_by(|a, b| (a.position, &a.id).cmp(&(b.position, &b.id)));
    cards
        .into_iter()
        .map(|card| {
            (
                card.id,
                card.position,
                card.revision,
                card.source,
                stored_content(&card.content).unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn live_batches_full_replay_and_checkpoint_restart_build_the_same_timeline() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    let db = Connection::open(root.path().join("manager.db")).unwrap();
    let corpus = db
        .prepare("SELECT chat_id,created_at,type,text,payload FROM events ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    // Record the corpus again through the live writer, in transactions of varying size.
    db.execute_batch(
        "DELETE FROM timeline_entries; DELETE FROM timeline_state; DELETE FROM events;",
    )
    .unwrap();
    drop(db);
    let mut batch = Vec::new();
    for (index, event) in corpus.into_iter().enumerate() {
        batch.push(event);
        if index % 3 != 2 && index % 7 != 0 {
            continue;
        }
        let events = std::mem::take(&mut batch);
        store
            .transaction(move |db| {
                for (run, created_at, kind, text, payload) in events {
                    let payload = payload
                        .map(|p| serde_json::from_str::<Value>(&p))
                        .transpose()?;
                    db.event_at(
                        &run,
                        &EventKind::from_adapter(&kind),
                        &text,
                        payload.as_ref(),
                        created_at,
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    let events = std::mem::take(&mut batch);
    store
        .write(move |db| {
            for (run, created_at, kind, text, payload) in events {
                let payload = payload
                    .map(|p| serde_json::from_str::<Value>(&p))
                    .transpose()?;
                db.event_at(
                    &run,
                    &EventKind::from_adapter(&kind),
                    &text,
                    payload.as_ref(),
                    created_at,
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    drop(store);

    let db = Connection::open(root.path().join("manager.db")).unwrap();
    for run in [CODEX, CLAUDE, OPENCODE] {
        let events = db
            .prepare("SELECT id,chat_id,created_at,type,text,payload FROM events WHERE chat_id=? ORDER BY id")
            .unwrap()
            .query_map([run], |row| {
                Ok(StoredEvent {
                    id: row.get(0)?,
                    chat_id: row.get(1)?,
                    created_at: row.get(2)?,
                    kind: EventKind::from_adapter(&row.get::<_, String>(3)?),
                    text: row.get(4)?,
                    payload: row
                        .get::<_, Option<String>>(5)?
                        .map(|p| serde_json::value::RawValue::from_string(p).unwrap()),
                    display_id: None,
                    timeline: false,
                })
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let recorded = events;
        let mut full = Replay::default();
        for event in &recorded {
            full.apply(event).unwrap();
        }
        let (state, cards) = full.finish();
        assert_eq!(stored(&db, run), normalize(cards.clone()), "{run}");
        let checkpoint: String = db
            .query_row(
                "SELECT state FROM timeline_state WHERE chat_id=?",
                [run],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(serde_json::from_str::<State>(&checkpoint).unwrap(), state);

        // Restarting from a persisted checkpoint continues exactly like the full replay.
        for split in 1..recorded.len() {
            let mut first = Replay::default();
            for event in &recorded[..split] {
                first.apply(event).unwrap();
            }
            let saved_state = serde_json::to_string(&first.state).unwrap();
            let saved_cards = serde_json::to_string(&first.cards).unwrap();
            let mut resumed = Replay {
                state: serde_json::from_str(&saved_state).unwrap(),
                cards: serde_json::from_str(&saved_cards).unwrap(),
                order: first.order,
                // The real writer reads these reasons from the retained source events.
                reasons: first.reasons,
            };
            for event in &recorded[split..] {
                resumed.apply(event).unwrap();
            }
            let (resumed_state, resumed_cards) = resumed.finish();
            assert_eq!(resumed_state, state);
            assert_eq!(normalize(resumed_cards), normalize(cards.clone()));
        }
    }
}

/// The wire both apps render: each run's UI events and the server's cards for them.
/// `CAIRN_UPDATE_FIXTURES=1` rewrites the shared corpus after a deliberate change.
#[tokio::test]
async fn shared_client_corpus_matches_the_server_timeline() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    // The tool-activity sample the apps already share, recorded as one more run.
    let sample: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/activity-events.json"
    ))
    .unwrap();
    store
        .transaction(move |db| {
            db.save_conversation_boundary(&serde_json::json!({ "id": ACTIVITY }))?;
            let mut state = db.run_state(OPENCODE)?.unwrap();
            state.chat_id = ACTIVITY.into();
            db.admit_run(
                &state,
                db.run_snapshot(OPENCODE)?.as_ref(),
                &serde_json::json!({}),
            )?;
            for (index, payload) in sample.into_iter().enumerate() {
                let kind = EventKind::from_adapter(payload["type"].as_str().unwrap());
                let text = crate::validation::text(&payload, "text");
                let data = payload.get("payload").unwrap_or(&payload);
                db.event_at(ACTIVITY, &kind, text, Some(data), index as i64)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let mut runs = Vec::new();
    for run in [CODEX, CLAUDE, OPENCODE, ACTIVITY] {
        let id = run.to_owned();
        let (events, entries) = store
            .read(move |db| {
                let events = crate::live::ui_events(
                    db.event_page(&id, 0, 1000)?,
                    crate::live::wire::Shape::Live,
                );
                Ok((events, window(db, &id, 0)?))
            })
            .await
            .unwrap();
        runs.push(serde_json::json!({ "runId": run, "events": events, "entries": entries }));
    }
    let corpus = serde_json::to_string_pretty(&serde_json::json!({ "runs": runs })).unwrap() + "\n";
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/timeline-corpus.json"
    );
    if std::env::var_os("CAIRN_UPDATE_FIXTURES").is_some() {
        std::fs::write(path, &corpus).unwrap();
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), corpus);
}

fn replay(events: &[(EventKind, &str, Value)]) -> Vec<TimelineEntry> {
    let stored = events
        .iter()
        .enumerate()
        .map(|(index, (kind, text, payload))| StoredEvent {
            id: index as i64 + 1,
            chat_id: "run".into(),
            created_at: index as i64,
            kind: kind.clone(),
            text: (*text).to_owned(),
            payload: (!payload.is_null())
                .then(|| serde_json::value::RawValue::from_string(payload.to_string()).unwrap()),
            display_id: None,
            timeline: false,
        })
        .collect::<Vec<_>>();
    let mut replay = Replay::default();
    for event in &stored {
        replay.apply(event).unwrap();
    }
    replay
        .finish()
        .1
        .into_iter()
        .map(|card| {
            let source = &stored[card.source as usize - 1];
            hydrate(
                card,
                &Source {
                    created_at: source.created_at,
                    kind: source.kind.clone(),
                    text: source.text.clone(),
                    payload: source
                        .payload
                        .as_ref()
                        .map(|p| serde_json::from_str(p.get()).unwrap()),
                },
                "run",
            )
        })
        .collect()
}

#[test]
fn reused_item_ids_remain_distinct_across_attempts_without_a_turn_marker() {
    let cards = replay(&[
        (
            EventKind::Status,
            "Preparing workspace",
            serde_json::json!({"attempt": true}),
        ),
        (
            EventKind::ItemUpdated,
            "",
            serde_json::json!({"item": {"id": "same", "type": "agent_message", "text": "first"}}),
        ),
        (
            EventKind::Status,
            "Preparing workspace",
            serde_json::json!({"attempt": true}),
        ),
        (
            EventKind::ItemUpdated,
            "",
            serde_json::json!({"item": {"id": "same", "type": "agent_message", "text": "second"}}),
        ),
    ]);
    let replies: Vec<_> = cards
        .iter()
        .filter_map(|card| match &card.content {
            TimelineContent::AgentMessage { text, state, .. } => {
                Some((card.attempt, text.as_str(), *state))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        replies,
        [
            (1, "first", TimelineState::Done),
            (2, "second", TimelineState::Running)
        ]
    );
}

#[test]
fn usage_limits_and_replies_repeating_a_failure_stay_in_the_run_log() {
    use serde_json::json;
    let reply = |text: &str| {
        (
            EventKind::ItemCompleted,
            "",
            json!({"item": {"id": "r", "type": "agent_message", "text": text}}),
        )
    };
    let cards = replay(&[
        (EventKind::ChatUser, "Go", Value::Null),
        (EventKind::TurnStarted, "", Value::Null),
        reply("You've hit your usage limit. Try again later."),
        (
            EventKind::TurnFailed,
            "",
            json!({"error": {"message": "You've hit your usage limit. Try again later.", "resetsAt": 1800000000000_i64}}),
        ),
        (
            EventKind::Error,
            "You've hit your usage limit. Try again later.",
            json!({"message": "You've hit your usage limit. Try again later."}),
        ),
        (EventKind::Status, "failed", Value::Null),
    ]);
    assert_eq!(shown(&cards), ["user: Go"]);
    let reply = cards
        .iter()
        .find(|card| card.id == "message:0:1:r")
        .unwrap();
    assert!(matches!(
        reply.content,
        TimelineContent::AgentMessage { echo: true, .. }
    ));
    // The runner repeats the failure without its reset: the latest card keeps it and is current.
    let quotas = cards
        .iter()
        .filter_map(|card| match &card.content {
            TimelineContent::Notice { notice } => notice.quota.as_ref(),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(quotas.len(), 2);
    assert!(!quotas[0].current && quotas[1].current);
    assert_eq!(quotas[1].resets_at, Some(1800000000000));
    assert_eq!(
        quotas[1].message,
        "You've hit your usage limit. Try again later."
    );

    // Claude Code says an API error as a reply; the failure card already reports it.
    let cards = replay(&[
        (EventKind::ChatUser, "Go", Value::Null),
        (EventKind::TurnStarted, "", Value::Null),
        (
            EventKind::ItemCompleted,
            "",
            json!({"item": {"id": "a", "type": "agent_message", "text": "API Error: 500"}}),
        ),
        (
            EventKind::TurnFailed,
            "API Error: 500",
            json!({"error": {"message": "API Error: 500"}}),
        ),
        (EventKind::ChatUser, "Again", Value::Null),
        (EventKind::TurnStarted, "", Value::Null),
        (EventKind::EngineRetry, "", json!({"attempt": 1})),
        (
            EventKind::TurnFailed,
            "Overloaded",
            json!({"error": {"message": "Overloaded"}}),
        ),
    ]);
    assert_eq!(
        shown(&cards),
        [
            "user: Go",
            "Failure Error: API Error: 500",
            "user: Again",
            "Failure Error: Overloaded"
        ]
    );
    // The engine gave up on its retries: they did not recover.
    let retry = cards
        .iter()
        .find(|card| notice_code(card) == Some(NoticeCode::EngineRetry))
        .unwrap();
    assert!(!notice(retry).recovered && !notice(retry).prominent);
}

#[test]
fn worker_and_timeline_agree_on_terminal_quota_failures() {
    use serde_json::json;
    let message = "Your workspace is out of credits. Ask your workspace owner to refill in order to continue.";
    let error = json!({ "message": message, "codexErrorInfo": "usageLimitExceeded" });
    for (event, expected) in [
        (json!({ "type": "turn.failed", "error": error }), true),
        (
            json!({ "type": "turn.failed", "error": error, "willRetry": true }),
            false,
        ),
        (
            json!({ "type": "turn.failed", "error": error, "runtimeDiskFailure": true }),
            false,
        ),
        (
            json!({ "type": "turn.failed", "error": { "message": "  Usage limit reached." } }),
            true,
        ),
        (
            json!({ "type": "turn.failed", "error": { "message": "Rate limit exceeded" } }),
            false,
        ),
    ] {
        let cards = replay(&[(EventKind::TurnFailed, "", event.clone())]);
        let quota = cards.iter().find_map(|card| match &card.content {
            TimelineContent::Notice { notice } => notice.quota.as_ref(),
            _ => None,
        });
        assert_eq!(quota.is_some(), expected, "{event}");
        assert_eq!(crate::run_output::exhausted(&event), expected, "{event}");
    }
}

#[test]
fn structured_usage_codes_hide_their_echo_unless_the_engine_retries() {
    use serde_json::json;
    let text = "Account usage is exhausted.";
    for code in [
        json!({"code": "usage_limit_reached"}),
        json!({"codexErrorInfo": "usageLimitExceeded"}),
    ] {
        let mut error = code.clone();
        error["message"] = text.into();
        let mut history = vec![
            (EventKind::TurnStarted, "", Value::Null),
            (
                EventKind::ItemCompleted,
                "",
                json!({"item": {"id": "echo", "type": "agent_message", "text": text}}),
            ),
            (EventKind::Error, text, error.clone()),
        ];
        let cards = replay(&history);
        assert!(shown(&cards).is_empty(), "{code}");
        let quota = cards
            .iter()
            .find_map(|card| match &card.content {
                TimelineContent::Notice { notice } => notice.quota.clone(),
                _ => None,
            })
            .unwrap();
        assert_eq!(quota.message, text);
        assert!(quota.current);

        error["willRetry"] = true.into();
        history[2] = (EventKind::Error, text, error);
        assert_eq!(shown(&replay(&history)).len(), 2, "{code}");
    }

    // An earlier turn's reply and the person's own quotation stay visible.
    let message = "You've hit your usage limit.";
    let cards = replay(&[
        (
            EventKind::ItemCompleted,
            "",
            json!({"item": {"id": "old", "type": "agent_message", "text": message}}),
        ),
        (EventKind::ChatUser, message, Value::Null),
        (EventKind::TurnStarted, "", Value::Null),
        (
            EventKind::TurnFailed,
            "",
            json!({"error": {"message": message}}),
        ),
        (
            EventKind::Error,
            "An unrelated error",
            json!({"message": "An unrelated error"}),
        ),
        (EventKind::TurnCompleted, "", Value::Null),
    ]);
    assert_eq!(
        shown(&cards),
        [
            format!("agent: {message} (Done)"),
            format!("user: {message}"),
            "Failure Error: An unrelated error".to_owned(),
        ]
    );
    // The turn moved on: its limit is no longer current.
    assert!(cards.iter().all(|card| !matches!(&card.content, TimelineContent::Notice { notice } if notice.quota.as_ref().is_some_and(|q| q.current))));
}

#[test]
fn reconnect_diagnostics_recover_and_event_shaped_stderr_stays_process_output() {
    let shaped =
        "{\"item\":{\"type\":\"agent_message\",\"text\":\"native diagnostic\",\"id\":\"x\"}}";
    let cards = replay(&[
        (EventKind::Diagnostic, "Reconnecting... 2/5", Value::Null),
        (EventKind::Diagnostic, shaped, Value::Null),
        (EventKind::TurnCompleted, "", Value::Null),
    ]);
    let reconnect = notice(&cards[0]);
    assert_eq!(reconnect.code, NoticeCode::Connection);
    assert!(reconnect.recovered && !reconnect.prominent);
    assert_eq!(reconnect.detail.as_deref(), Some("Reconnecting... 2/5"));
    assert_eq!(notice(&cards[1]).code, NoticeCode::Diagnostic);
    assert_eq!(notice(&cards[1]).detail.as_deref(), Some(shaped));
    assert!(
        cards
            .iter()
            .all(|card| !matches!(card.content, TimelineContent::AgentMessage { .. }))
    );
}

#[tokio::test]
async fn background_wait_tracks_changes_resumption_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    let wait = |tasks: serde_json::Value| serde_json::json!({"tasks": tasks});
    store
        .event(
            CODEX,
            &EventKind::TurnWaiting,
            "",
            Some(wait(serde_json::json!([
                {"id":"one", "description":"Build"}, {"id":"two", "description":" "}
            ]))),
        )
        .await
        .unwrap();
    let first = cards(&store, CODEX)
        .await
        .into_iter()
        .filter_map(|entry| match entry.content {
            TimelineContent::Notice { notice }
                if notice.code == NoticeCode::BackgroundTasks && notice.waiting_since.is_some() =>
            {
                Some((entry.id, notice))
            }
            _ => None,
        })
        .next_back()
        .unwrap();
    let since = first.1.waiting_since.unwrap();
    assert_eq!(first.1.tasks, vec!["Build", ""]);
    assert_eq!(first.1.task_ids, vec!["one", "two"]);
    store
        .event(
            CODEX,
            &EventKind::ItemUpdated,
            "",
            Some(serde_json::json!({"item":{"type":"subagent","id":"child"}})),
        )
        .await
        .unwrap();
    store
        .event(
            CODEX,
            &EventKind::TurnWaiting,
            "",
            Some(wait(
                serde_json::json!([{"id":"two", "description":"Watch"}]),
            )),
        )
        .await
        .unwrap();
    let active = cards(&store, CODEX)
        .await
        .into_iter()
        .filter_map(|entry| match entry.content {
            TimelineContent::Notice { notice }
                if notice.code == NoticeCode::BackgroundTasks && notice.waiting_since.is_some() =>
            {
                Some(notice)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].waiting_since, Some(since));
    assert_eq!(active[0].tasks, vec!["Watch"]);
    drop(store);
    let store = Store::open(root.path()).unwrap();
    store
        .event(
            CODEX,
            &EventKind::ItemStarted,
            "",
            Some(serde_json::json!({"item":{"type":"command_execution","id":"cmd"}})),
        )
        .await
        .unwrap();
    assert!(cards(&store, CODEX).await.into_iter().all(|entry| !matches!(entry.content,
        TimelineContent::Notice { notice } if notice.code == NoticeCode::BackgroundTasks && notice.waiting_since.is_some()
    )));
    store
        .event(
            CODEX,
            &EventKind::TurnWaiting,
            "",
            Some(wait(serde_json::json!([]))),
        )
        .await
        .unwrap();
    assert!(cards(&store, CODEX).await.into_iter().all(|entry| !matches!(entry.content,
        TimelineContent::Notice { notice } if notice.code == NoticeCode::BackgroundTasks && notice.waiting_since.is_some()
    )));
}

#[tokio::test]
async fn empty_wait_ends_the_interval_and_a_new_wait_gets_a_new_start() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    store
        .transaction(|db| {
            for (at, tasks) in [
                (1000, serde_json::json!([{"description":"first"}])),
                (2000, serde_json::json!([])),
                (3000, serde_json::json!([{"description":"second"}])),
            ] {
                db.event_at(
                    CODEX,
                    &EventKind::TurnWaiting,
                    "",
                    Some(&serde_json::json!({"tasks":tasks})),
                    at,
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let active = cards(&store, CODEX)
        .await
        .into_iter()
        .filter_map(|entry| match entry.content {
            TimelineContent::Notice { notice }
                if notice.code == NoticeCode::BackgroundTasks && notice.waiting_since.is_some() =>
            {
                Some(notice)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].waiting_since, Some(3000));
    assert_eq!(active[0].tasks, vec!["second"]);
    store
        .event(
            CODEX,
            &EventKind::ItemUpdated,
            "",
            Some(
                serde_json::json!({"item":{"type":"agent_message","id":"reply","text":"resumed"}}),
            ),
        )
        .await
        .unwrap();
    assert!(cards(&store, CODEX).await.into_iter().all(|entry| !matches!(entry.content,
        TimelineContent::Notice { notice } if notice.code == NoticeCode::BackgroundTasks && notice.waiting_since.is_some()
    )));
}

#[tokio::test]
async fn plan_delivery_flag_is_hydrated_without_changing_the_stored_card_or_private_answer() {
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    store
        .event(
            CODEX,
            &EventKind::ChatUser,
            "",
            Some(serde_json::json!({
                "messageId": "protected-attachment", "text": "", "plan": true,
                "attachments": [{ "id": "attachment", "name": "design.txt", "kind": "file" }]
            })),
        )
        .await
        .unwrap();
    let shown = cards(&store, CODEX).await;
    let entry = shown.iter().find(|entry| matches!(&entry.content, TimelineContent::UserMessage { message_id, .. } if message_id.as_deref() == Some("protected-attachment"))).unwrap();
    assert!(
        matches!(&entry.content, TimelineContent::UserMessage { plan: true, text, attachments, .. } if text.is_empty() && attachments.len() == 1)
    );
    let source = entry.source;
    assert_eq!(
        store
            .read(move |db| Ok(db.0.query_row(
                "SELECT content FROM timeline_entries WHERE chat_id=? AND source=?",
                rusqlite::params![CODEX, source],
                |row| row.get::<_, String>(0)
            )?))
            .await
            .unwrap(),
        "{}"
    );
    drop(store);
    let reopened = Store::open(root.path()).unwrap();
    assert!(cards(&reopened, CODEX).await.iter().any(|entry| matches!(&entry.content, TimelineContent::UserMessage { plan: true, message_id, .. } if message_id.as_deref() == Some("protected-attachment"))));
}

#[tokio::test]
async fn turn_timing_survives_replay_without_observing_the_stream() {
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store.transaction(|db| {
        db.save_conversation_boundary(&json!({ "id": "chat" }))?;
        db.put_message(&json!({
            "chatId": "chat",
            "id": "m",
            "text": "private request",
            "status": "delivered",
            "createdAt": 1000
        }))?;
        let emit = |at, kind, payload: Value| db.event_at("chat", &kind, "", Some(&payload), at);
        emit(3000, EventKind::Status, json!({ "attempt": true, "turnMessageId": "m" }))?;
        emit(4000, EventKind::ChatUser, json!({ "messageId": "m", "createdAt": 1000 }))?;
        emit(4500, EventKind::ItemStarted, json!({
            "item": { "type": "agent_message", "id": "child", "parent_id": "p", "text": "child" }
        }))?;
        emit(6000, EventKind::ItemStarted, json!({ "item": { "type": "command_execution" } }))?;
        let reply = |body: &str| json!({
            "item": { "type": "agent_message", "id": "a", "text": body }
        });
        emit(6500, EventKind::ItemStarted, reply(""))?;
        emit(11000, EventKind::ItemUpdated, reply("first"))?;
        emit(1_200_000, EventKind::ItemCompleted, reply("private final text"))?;
        Ok(())
    }).await.unwrap();
    drop(store);

    let store = Store::open(root.path()).unwrap();
    store
        .read(|db| {
            let mut run = json!({
                "chatId": "chat",
                "chatExecution": { "messageId": "m" },
                "status": "succeeded",
                "finishedAt": 1_201_000
            });
            assert_eq!(
                serde_json::to_value(turn_timing(db, &run)?)?,
                json!({
                    "queueMs": 2000,
                    "firstActivityMs": 3000,
                    "firstTextMs": 8000,
                    "executionMs": 1198000,
                    "totalMs": 1200000
                })
            );
            let state = serde_json::to_string(&state(db, "chat")?)?;
            assert!(!state.contains("private"));
            run["status"] = "running".into();
            assert!(turn_timing(db, &run)?.is_none());
            run["status"] = "failed".into();
            run["chatExecution"]["messageId"] = "other".into();
            assert!(turn_timing(db, &run)?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn turn_timing_excludes_echoes_and_matches_plans_across_retries() {
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store.transaction(|db| {
        db.save_conversation_boundary(&json!({ "id": "chat" }))?;
        let emit = |at, kind, payload: Value| db.event_at("chat", &kind, "", Some(&payload), at);
        let marker = |id| json!({ "attempt": true, "turnMessageId": id });
        let sample = || Ok::<_,crate::error::Error>(state(db, "chat")?.timing.unwrap().finish("m", 100, 1000));
        assert!(state(db, "chat")?.timing.is_none());
        emit(200, EventKind::Status, marker("m"))?;
        emit(250, EventKind::ItemCompleted, json!({
            "item": { "type": "agent_message", "id": "a", "text": "API Error: 500" }
        }))?;
        emit(260, EventKind::TurnFailed, json!({ "error": { "message": "API Error: 500" } }))?;
        assert_eq!(sample()?.unwrap().first_text_ms, None);
        emit(300, EventKind::Status, marker("m"))?;
        emit(320, EventKind::ChatUser, json!({ "messageId": "steer", "turnMessageId": "m" }))?;
        let plan = |id, parent| json!({
            "item": { "type": "proposed_plan", "request_id": id, "parent_id": parent, "text": "draft" }
        });
        emit(330, EventKind::ItemCompleted, plan("other", ""))?;
        emit(340, EventKind::ItemCompleted, plan("m", "child"))?;
        emit(350, EventKind::ItemUpdated, plan("m", ""))?;
        assert_eq!(sample()?.unwrap().first_text_ms, None);
        emit(400, EventKind::ItemCompleted, plan("m", ""))?;
        assert_eq!(sample()?.unwrap().first_text_ms, Some(200));
        emit(420, EventKind::ItemCompleted, json!({
            "item": { "type": "agent_message", "id": "a", "text": "later" }
        }))?;
        let timing = sample()?.unwrap();
        assert_eq!(timing.queue_ms, 100);
        assert_eq!(timing.first_activity_ms, Some(50));
        assert_eq!(timing.first_text_ms, Some(200));
        emit(500, EventKind::Status, marker("next"))?;
        assert!(sample()?.is_none());
        assert!(state(db, "chat")?.timing.unwrap().finish("next", 600, 1000).is_none());
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn turn_timing_ignores_a_recovered_summary_after_restart() {
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            let run = serde_json::from_value(json!({
                "chatId": "chat",
                "status": "succeeded",
                "summary": "Recovered text",
                "finishedAt": 5000
            }))?;
            db.admit_run(&run, None, &json!({}))?;
            db.event_at(
                "chat",
                &EventKind::Status,
                "Preparing workspace",
                Some(&json!({ "attempt": true, "turnMessageId": "message" })),
                1000,
            )?;
            let before = state(db, "chat")?.timing.unwrap();
            db.restore_chat_summaries(None)?;
            assert!(
                window(db, "chat", 0)?
                    .iter()
                    .any(|entry| matches!(entry.content, TimelineContent::AgentMessage { .. }))
            );
            let after = state(db, "chat")?.timing.unwrap();
            assert_eq!(before, after);
            Ok(())
        })
        .await
        .unwrap();
}

#[test]
fn a_requested_stop_echoed_by_any_adapter_is_not_a_failure_card() {
    for message in [
        "Conversation stopped.",
        "Claude execution stopped.",
        "OpenCode execution stopped.",
        "Antigravity execution stopped.",
    ] {
        let cards = replay(&[(
            EventKind::TurnFailed,
            message,
            serde_json::json!({ "error": { "message": message } }),
        )]);
        assert!(!notice(&cards[0]).prominent, "{message}");
    }
}

#[tokio::test]
async fn an_environment_keep_is_a_notice_with_its_reason_read_from_the_source() {
    let replayed = replay(&[
        (
            EventKind::Status,
            "Environment kept until 2026-12-25T15:30:00Z.",
            serde_json::json!({ "environmentKeep": { "until": 1_798_212_600_000_i64, "reason": "Postgres for the next step" } }),
        ),
        (
            EventKind::Status,
            "Environment keep ended.",
            serde_json::json!({ "environmentKeep": { "ended": "person" } }),
        ),
    ]);
    let notices: Vec<_> = replayed.iter().map(notice).collect();
    assert_eq!(notices.len(), 2);
    assert!(
        notices
            .iter()
            .all(|notice| notice.code == NoticeCode::EnvironmentKeep
                && notice.prominent
                && notice.state == TimelineState::Info)
    );
    let kept = notices[0].environment_keep.as_ref().unwrap();
    assert_eq!(kept.until, Some(1_798_212_600_000));
    assert_eq!(kept.reason.as_deref(), Some("Postgres for the next step"));
    assert_eq!(kept.ended, None);
    assert_eq!(
        notices[1].environment_keep.as_ref().unwrap().ended,
        Some(cairn_contracts::EnvironmentKeepEnd::Person)
    );

    // The stored card keeps no agent text: hydration reads it from the event again.
    let root = tempfile::tempdir().unwrap();
    let store = seeded_store(root.path()).await;
    store
        .event(
            CODEX,
            &EventKind::Status,
            "Environment kept until 2026-12-25T15:30:00Z.",
            Some(serde_json::json!({ "environmentKeep": { "until": 1_798_212_600_000_i64, "reason": "private reason text" } })),
        )
        .await
        .unwrap();
    let stored = store
        .read(|db| {
            Ok(db
                .0
                .query_row(
                    "SELECT content FROM timeline_entries WHERE chat_id=? ORDER BY position DESC LIMIT 1",
                    [CODEX],
                    |row| row.get::<_, String>(0),
                )?)
        })
        .await
        .unwrap();
    assert!(stored.contains("environmentKeep") && !stored.contains("private reason text"));
    let live = cards(&store, CODEX).await;
    let last = notice(live.last().unwrap());
    assert_eq!(
        last.environment_keep.as_ref().unwrap().reason.as_deref(),
        Some("private reason text")
    );
}
