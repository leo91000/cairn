use super::*;
use crate::store::Store;
use cairn_contracts::EventKind;
use serde_json::json;

#[cfg(target_os = "linux")]
mod measurements;

const ID: &str = "00000000-0000-4000-8000-000000000001";
const OTHER: &str = "00000000-0000-4000-8000-000000000002";

fn input(query: &str) -> SearchChatsInput {
    serde_json::from_value(json!({ "query": query })).unwrap()
}

fn reply(db: &Db<'_>, chat: &str, item: &str, text: &str) -> Result<()> {
    let payload = json!({
        "item": { "id": item, "text": text, "type": "agent_message" }
    });
    db.event(chat, &EventKind::ItemCompleted, "", Some(&payload))
}

async fn fixture(check: impl FnOnce(&Db<'_>) -> Result<()> + Send + 'static) {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(move |db| {
            db.save_conversation_boundary(&json!({
                "id": ID, "title": "Shared work", "projectId": ID, "agentId": OTHER,
            }))?;
            check(db)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn opens_exact_historical_occurrence_without_reading_or_accepting_replacements() {
    fixture(|db| {
        let prompt = "\"migration sans interruption\"";
        let answer = format!(
            "Migration **sans** interruption. {}\n\n```\nmigration sans interruption\n```\n\nConclusion",
            "x".repeat(900)
        );
        reply(db, ID, "target", &answer)?;
        for index in 0..500 {
            reply(db, ID, &format!("other-{index}"), "Later message")?;
        }

        let page = search(db, input(prompt), Some("reader"))?;
        assert!(page.latest_revision.is_none());
        let hits = page.hits;
        assert_eq!(hits.len(), 2);
        let anchor = hits[1].anchor.clone();
        assert_eq!(anchor.occurrence, 1);
        assert!(hits[1].before.starts_with('…'));
        assert!(hits[1].after.contains("Conclusion"));

        let mut read = input(prompt);
        read.open = Some(anchor);
        let opened = search(db, read.clone(), Some("reader"))?;
        assert!(!opened.stale);
        assert_eq!(opened.hits[0].matched, "migration sans interruption");
        assert!(opened.hits[0].before.starts_with("Migration sans interruption"));
        assert_eq!(opened.latest_revision.as_deref(), Some("501"));
        reply(db, ID, "other-499", "One more line")?;
        let polled = search(db, read.clone(), Some("reader"))?;
        assert_eq!(polled.latest_revision.as_deref(), Some("502"));
        assert_eq!(polled.hits, opened.hits);

        assert!(db.read_marks("reader")?.is_empty());
        assert_eq!(db.read_start("reader")?, None);

        reply(db, ID, "target", "Updated migration sans interruption")?;
        assert!(search(db, read, None)?.stale);
        let hits = search(db, input(prompt), None)?.hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].before, "Updated ");
        Ok(())
    }).await;
}

#[tokio::test]
async fn excludes_private_answers_placeholders_and_tool_activity_even_on_direct_lookup() {
    fixture(|db| {
        db.event(ID, &EventKind::ChatUser, "Answered a private question.", Some(&json!({
            "text": "needle",
        })))?;
        db.0.execute(
            "INSERT INTO chat_messages(id,chat_id,revision,text,provider,model,reasoning,speed,mode,status,created_at)
             VALUES('m',?,'r','Questionnaire response','','','','','queue','delivered',1)",
            [ID],
        )?;
        db.0.execute("INSERT INTO question_answer_deliveries VALUES('m','needle',1)", [])?;
        db.event(ID, &EventKind::ChatUser, "", Some(&json!({
            "messageId": "m", "text": "needle",
        })))?;
        db.event(ID, &EventKind::ItemCompleted, "needle", Some(&json!({
            "item": { "type": "command_execution", "text": "needle" },
        })))?;
        assert!(search(db, input("private"), None)?.hits.is_empty());
        assert!(search(db, input("needle"), None)?.hits.is_empty());
        for id in 1..=3 {
            let mut read = input("needle");
            read.open = Some(SearchAnchor {
                chat_id: ConversationId(ID.into()),
                source: SearchSource::User,
                entry_id: format!("user:{id}"),
                revision: id.to_string(),
                occurrence: 0,
            });
            assert!(search(db, read, None)?.stale);
        }
        Ok(())
    }).await;
}

#[tokio::test]
async fn a_visible_plan_advances_activity_without_moving_an_older_passage() {
    fixture(|db| {
        reply(db, ID, "old", "Historical passage")?;
        let mut read = input("passage");
        read.open = Some(search(db, read.clone(), None)?.hits.remove(0).anchor);
        let opened = search(db, read.clone(), None)?;
        assert_eq!(opened.latest_revision.as_deref(), Some("1"));

        for (text, parent) in [("Child", Some("child")), ("", None), ("Proposal", None)] {
            let payload = json!({
                "item": { "id": "p", "type": "proposed_plan", "text": text, "parent_id": parent }
            });
            db.event(ID, &EventKind::ItemCompleted, "", Some(&payload))?;
            let polled = search(db, read.clone(), None)?;
            assert!(!polled.stale);
            assert_eq!(polled.hits, opened.hits);
            let expected = if text == "Proposal" { "4" } else { "1" };
            assert_eq!(polled.latest_revision.as_deref(), Some(expected));
        }
        reply(db, ID, "new", "Continuing work")?;
        assert_eq!(
            search(db, read, None)?.latest_revision.as_deref(),
            Some("5")
        );
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn proposals_are_top_level_completed_and_current_within_their_turn() {
    fixture(|db| {
        let plan = |text: &str, parent: Option<&str>| {
            let payload = json!({
                "item": { "id": "p", "type": "proposed_plan", "text": text, "parent_id": parent }
            });
            db.event(ID, &EventKind::ItemCompleted, "", Some(&payload))
        };
        plan("Plan A", None)?;
        let mut request = input("plan");
        request.source = Some(SearchSource::Plan);
        let anchor = search(db, request.clone(), None)?.hits.remove(0).anchor;
        request.open = Some(anchor);
        let opened = search(db, request.clone(), None)?;
        assert!(!opened.stale);
        assert_eq!(opened.latest_revision.as_deref(), Some("1"));
        plan("Plan B", None)?;
        assert!(search(db, request.clone(), None)?.stale);
        db.event(ID, &EventKind::TurnStarted, "", None)?;
        plan("Plan C", None)?;
        plan("Plan D", Some("child"))?;
        reply(db, ID, "p", "Other plan")?;
        request.open = None;
        let hits = search(db, request, None)?.hits;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].after, " C");
        assert_eq!(hits[1].after, " B");
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn filters_and_open_revalidate_membership_and_active_lifecycle() {
    fixture(|db| {
        db.save_conversation_boundary(&json!({ "id": OTHER, "title": "Other work" }))?;
        db.event(ID, &EventKind::ChatUser, "Work request", None)?;
        db.0.execute(
            "INSERT INTO conversation_groups VALUES('reader','g','Objective')",
            [],
        )?;
        db.0.execute(
            "INSERT INTO conversation_group_members VALUES('reader','g',?)",
            [ID],
        )?;
        assert_eq!(search(db, input("work"), None)?.hits.len(), 3);
        for filters in [
            json!({ "query": "work", "projectId": OTHER }),
            json!({ "query": "work", "agentId": ID }),
        ] {
            assert!(
                search(db, serde_json::from_value(filters)?, None)?
                    .hits
                    .is_empty()
            );
        }

        let mut request: SearchChatsInput = serde_json::from_value(json!({
            "query": "work", "groupId": "g", "agentId": OTHER, "projectId": ID, "source": "user",
        }))?;
        assert_eq!(search(db, request.clone(), None).unwrap_err().status, 403);
        assert_eq!(
            search(db, request.clone(), Some("other"))
                .unwrap_err()
                .status,
            404
        );
        let hits = search(db, request.clone(), Some("reader"))?.hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched, "Work");
        request.open = Some(hits[0].anchor.clone());
        request.chat_id = Some(ConversationId(OTHER.into()));
        assert!(search(db, request.clone(), Some("reader"))?.stale);
        request.chat_id = None;
        db.0.execute("DELETE FROM conversation_group_members", [])?;
        assert!(search(db, request.clone(), Some("reader"))?.stale);
        request.group_id = None;
        let opened = search(db, request.clone(), None)?;
        assert!(!opened.stale);
        assert_eq!(opened.latest_revision.as_deref(), Some("0"));
        db.0.execute(
            "UPDATE conversations SET lifecycle='deleted' WHERE id=?",
            [ID],
        )?;
        assert!(search(db, request, None)?.stale);
        let hits = search(db, input("work"), None)?.hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].anchor.chat_id.0, OTHER);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn pages_diversify_delegation_families_and_resume_inside_a_message() {
    fixture(|db| {
        reply(db, ID, "many", &"term ".repeat(100))?;
        for i in 0..60 {
            let id = format!("10000000-0000-4000-8000-{i:012}");
            db.save_conversation_boundary(&json!({
                "id": id, "createdAt": i + 1,
                "requestedBy": { "chatId": OTHER },
            }))?;
            reply(db, &id, "unique", "term")?;
        }
        let mut request = input("term");
        let mut page = search(db, request.clone(), None)?;
        assert!(page.hits.iter().any(|hit| hit.anchor.chat_id.0 == ID));
        let mut seen = HashSet::new();
        loop {
            for hit in page.hits {
                assert!(seen.insert((hit.anchor.chat_id.0, hit.anchor.occurrence)));
            }
            let Some(cursor) = page.next_cursor else {
                break;
            };
            assert!(cursor.len() <= MAX_CURSOR);
            request.cursor = Some(cursor);
            page = search(db, request.clone(), None)?;
            assert!(!page.stale);
        }
        assert_eq!(seen.len(), 160);

        // A cursor never confers access to a conversation that disappeared.
        db.remove_conversation(ID)?;
        let stale = search(db, request.clone(), None)?;
        assert!(stale.stale && stale.hits.is_empty());
        request.cursor = Some("invalid".into());
        assert_eq!(search(db, request, None).unwrap_err().status, 400);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn proposals_keep_distinct_requests_and_retire_replays_across_turns() {
    fixture(|db| {
        let propose = |text: &str, request: Option<&str>| {
            let payload = json!({
                "item": { "id": "p", "type": "proposed_plan", "text": text, "request_id": request }
            });
            db.event(ID, &EventKind::ItemCompleted, "", Some(&payload))
        };
        propose("Plan A", Some("first"))?;
        propose("Plan B", Some("second"))?;
        propose("Plan C", None)?;
        let mut request = input("plan");
        request.source = Some(SearchSource::Plan);
        let first = search(db, request.clone(), None)?.hits;
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].after, " C");
        assert_eq!(first[1].after, " A");

        db.event(ID, &EventKind::TurnCompleted, "", None)?;
        propose("Plan D", Some("first"))?;
        let current = search(db, request.clone(), None)?.hits;
        assert_eq!(current.len(), 2);
        assert_eq!(current[0].after, " D");
        assert_eq!(current[1], first[0]);

        request.open = Some(first[1].anchor.clone());
        assert!(search(db, request.clone(), None)?.stale);
        request.open = Some(first[0].anchor.clone());
        assert!(!search(db, request, None)?.stale);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn a_page_offset_cannot_skip_matches_in_a_rewritten_document() {
    fixture(|db| {
        reply(db, ID, "stream", &"term ".repeat(40))?;
        let mut request = input("term");
        let page = search(db, request.clone(), None)?;
        assert_eq!(page.hits.len(), PAGE);
        request.cursor = page.next_cursor;
        assert!(request.cursor.is_some());
        reply(db, ID, "stream", &"term ".repeat(5))?;
        let stale = search(db, request, None)?;
        assert!(stale.stale && stale.hits.is_empty());
        assert_eq!(search(db, input("term"), None)?.hits.len(), 5);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn plan_hits_and_direct_lookup_preserve_anonymous_plans_and_sqlite_identity() {
    fixture(|db| {
        for (id, label) in [
            (Some(json!(null)), "first"),
            (Some(json!(null)), "second"),
            (None, "missing"),
            (Some(json!(1)), "superseded"),
            (Some(json!("1")), "text"),
            (Some(json!(1.0)), "numeric"),
        ] {
            let mut payload = json!({
                "item": { "type": "proposed_plan", "text": format!("Plan {label}") }
            });
            if let Some(id) = id {
                payload["item"]["id"] = id;
            }
            db.event(ID, &EventKind::ItemCompleted, "", Some(&payload))?;
        }

        let mut request = input("Plan");
        request.source = Some(SearchSource::Plan);
        let hits = search(db, request.clone(), None)?.hits;
        let labels = hits.iter().map(|hit| hit.after.trim()).collect::<Vec<_>>();
        assert_eq!(labels, ["numeric", "text", "missing", "second", "first"]);
        for hit in hits {
            request.open = Some(hit.anchor.clone());
            assert_eq!(search(db, request.clone(), None)?.hits, [hit]);
        }
        Ok(())
    })
    .await;
}
