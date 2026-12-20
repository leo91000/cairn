use super::*;
use crate::{config::id, store::Store};

fn command(op: &str, expected: u64) -> Value {
    json!({
        "op": op, "blockId": "cost", "requestId": id(), "expectedRevision": expected,
    })
}

fn save(expected: u64) -> Value {
    let source = json!({
        "version": 1, "id": "cost", "summary": "Original",
        "nodes": [{ "id": "details", "kind": "input", "label": "Notes" }],
    });
    let mut args = command("save", expected);
    args["source"] = source.to_string().into();
    args["note"] = "Private draft".into();
    args["values"] = json!({ "details": "Personal" });
    args["scenarios"] = json!([{ "draft": "Comparison", "values": { "details": "Alternative" } }]);
    args["pinned"] = true.into();
    args
}

fn write(op: &str, expected: u64, message: &str) -> Value {
    let mut args = command(op, expected);
    args["text"] = message.into();
    args
}

async fn fixture() -> (tempfile::TempDir, Store) {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            Ok(())
        })
        .await
        .unwrap();
    (root, store)
}

async fn change(store: &Store, actor: &str, args: Value) -> Result<Value> {
    apply(store, Notebook::new("chat", actor, false), args).await
}

async fn apply(store: &Store, mut book: Notebook, args: Value) -> Result<Value> {
    let mutation = Mutation::parse(args)?;
    mutation.validate().await?;
    let removal = matches!(mutation.change, Change::Delete {} | Change::Revoke {});
    store
        .transaction(move |db| {
            let context = ResumeContext::Human(book.actor.clone());
            book.authorize(db, &context, !removal)?;
            book.apply(db, mutation)
        })
        .await
}

fn revision(response: &Value) -> u64 {
    response["receipt"]["revision"].as_u64().unwrap()
}

#[tokio::test]
async fn private_sync_conflicts_and_replays_never_restore_removed_content() {
    let (_root, store) = fixture().await;
    let input = save(0);
    let initial = change(&store, "one", input.clone()).await.unwrap();
    assert_eq!(initial["private"][0]["pinned"], true);
    assert_eq!(initial["private"][0]["scenarios"][0]["draft"], "Comparison");
    assert_eq!(initial["receipt"]["replayed"], false);
    let other = change(&store, "two", write("publish", 0, "Approved summary"))
        .await
        .unwrap();
    assert_eq!(other["private"], json!([]));
    let updated = change(&store, "one", save(revision(&initial)))
        .await
        .unwrap();
    assert_eq!(updated["shared"], other["shared"]);
    assert!(!updated["shared"].to_string().contains("Private"));
    assert_eq!(
        change(&store, "one", save(revision(&initial)))
            .await
            .unwrap_err()
            .status,
        409
    );
    let mut different = input.clone();
    different["note"] = "Changed".into();
    assert_eq!(
        change(&store, "one", different).await.unwrap_err().status,
        409
    );

    change(&store, "one", command("delete", revision(&updated)))
        .await
        .unwrap();
    let replay = change(&store, "one", input).await.unwrap();
    assert_eq!(replay["receipt"]["replayed"], true);
    assert_eq!(revision(&replay), revision(&initial));
    assert_eq!(replay["private"], json!([]));
    assert!(!replay.to_string().contains("Personal"));
    let recreated = change(&store, "one", save(0)).await.unwrap();
    assert!(revision(&recreated) > revision(&updated));
}

#[tokio::test]
async fn shared_decisions_serialize_and_anchors_survive_replacement() {
    let (_root, store) = fixture().await;
    let first = write("publish", 0, "An approved excerpt");
    let summary = change(&store, "one", first.clone()).await.unwrap();
    let published = revision(&summary);
    let mut comment = write("comment", published, "Check the range");
    comment["anchor"] = "Row 1".into();
    let posted = change(&store, "two", comment.clone()).await.unwrap();
    let mut resolve = command("resolve", revision(&posted));
    // A UUID in another letter case names the same comment.
    resolve["commentId"] = comment["requestId"].as_str().unwrap().to_uppercase().into();
    assert_eq!(
        change(&store, "three", resolve.clone())
            .await
            .unwrap_err()
            .status,
        403
    );
    let resolved = change(&store, "two", resolve).await.unwrap();
    let rev = revision(&resolved);
    let (a, b) = tokio::join!(
        change(&store, "one", write("decide", rev, "A")),
        change(&store, "two", write("decide", rev, "B")),
    );
    let (winner, conflict, actor) = match (a, b) {
        (Ok(v), Err(e)) => (v, e, "one"),
        (Err(e), Ok(v)) => (v, e, "two"),
        _ => panic!("exactly one response must win"),
    };
    assert_eq!(conflict.status, 409);
    assert_eq!(winner["shared"][0]["decision"]["actor"], actor);
    let current = revision(&winner);
    assert_eq!(
        change(&store, "two", write("decide", current, "Again"))
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        change(&store, "two", command("revoke", current))
            .await
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        change(&store, "two", write("publish", current, "Replacement"))
            .await
            .unwrap_err()
            .status,
        403
    );
    let replaced = change(&store, "one", write("publish", current, "New excerpt"))
        .await
        .unwrap();
    let item = &replaced["shared"][0];
    assert!(item["decision"].is_null());
    assert_eq!(item["sourceRevision"], revision(&replaced));
    assert_eq!(item["comments"][0]["sourceRevision"], published);
    assert_eq!(item["comments"][0]["resolved"], true);
    assert_eq!(item["comments"][0]["anchor"], "Row 1");
    assert_eq!(item["expiresAt"], summary["shared"][0]["expiresAt"]);
    change(&store, "one", command("revoke", revision(&replaced)))
        .await
        .unwrap();
    let replay = change(&store, "one", first).await.unwrap();
    assert_eq!(replay["shared"], json!([]));
}

#[tokio::test]
async fn a_full_discussion_stops_only_its_own_view() {
    let (_root, store) = fixture().await;
    let mut current = revision(
        &change(&store, "one", write("publish", 0, "Excerpt"))
            .await
            .unwrap(),
    );
    let long = "x".repeat(4000);
    let full = loop {
        match change(&store, "two", write("comment", current, &long)).await {
            Ok(view) => current = revision(&view),
            Err(error) => break error,
        }
    };
    assert_eq!(full.status, 413);
    // Comments never take the decision's room: the longest decision still fits, and the
    // full chat still lists.
    let decided = change(&store, "one", write("decide", current, &"é".repeat(4000)))
        .await
        .unwrap();
    assert_eq!(decided["shared"][0]["decision"]["actor"], "one");
    let mut other = write("publish", 0, "Another block");
    other["blockId"] = "other".into();
    let listed = change(&store, "one", other).await.unwrap();
    assert_eq!(listed["shared"].as_array().unwrap().len(), 2);

    // The chat's shared slots are bounded with a refusal that says who can free one.
    for n in 2..LIMIT {
        let mut more = write("publish", 0, "More");
        more["blockId"] = format!("more{n}").into();
        change(&store, "one", more).await.unwrap();
    }
    let mut last = write("publish", 0, "One too many");
    last["blockId"] = "last".into();
    let refused = change(&store, "two", last).await.unwrap_err();
    assert_eq!(refused.status, 413);
    assert!(
        refused.message.contains("16 shared views"),
        "{}",
        refused.message
    );
    // Commenting on a view that is gone is still "unavailable" in a full chat.
    let mut missing = write("comment", 0, "Late");
    missing["blockId"] = "gone".into();
    assert_eq!(
        change(&store, "two", missing).await.unwrap_err().status,
        404
    );

    // A retention the client could not read is refused, never defaulted.
    let mut unread = save(0);
    unread["days"] = Value::Null;
    assert!(matches!(Mutation::parse(unread), Err(error) if error.status == 400));
    // A long retention gets the retention message, not a generic field error.
    let mut long = save(0);
    long["days"] = 365.into();
    let error = Mutation::parse(long).unwrap().validate().await.unwrap_err();
    assert!(error.message.contains("1–90 days"), "{}", error.message);
}

#[tokio::test]
async fn the_chat_owner_moderates_shared_views_and_comments() {
    let (_root, store) = fixture().await;
    let published = change(&store, "member", write("publish", 0, "Shared excerpt"))
        .await
        .unwrap();
    let comment = write("comment", revision(&published), "Off topic");
    let posted = change(&store, "other", comment.clone()).await.unwrap();
    let owner = || {
        let mut book = Notebook::new("chat", "owner", false);
        book.moderator = true;
        book
    };
    let mut resolve = command("resolve", revision(&posted));
    resolve["commentId"] = comment["requestId"].clone();
    let resolved = apply(&store, owner(), resolve).await.unwrap();
    assert_eq!(resolved["shared"][0]["comments"][0]["resolved"], true);
    let revoked = apply(&store, owner(), command("revoke", revision(&resolved)))
        .await
        .unwrap();
    assert_eq!(revoked["shared"], json!([]));
}

#[tokio::test]
async fn active_chat_and_current_access_are_required_and_purge_removes_receipts() {
    let (_root, store) = fixture().await;
    let published = change(&store, "one", write("publish", 0, "Public portion"))
        .await
        .unwrap();
    let initial = change(&store, "one", save(0)).await.unwrap();
    store
        .transaction(move |db| {
            let mut book = Notebook::new("chat", "one", false);
            let mut expired_member = Notebook::new("chat", "two", true);
            let member = ResumeContext::Human("two".into());
            assert_eq!(
                expired_member
                    .authorize(db, &member, true)
                    .unwrap_err()
                    .status,
                403
            );
            // Without the agent's access a member still reads the chat's discussion.
            expired_member.authorize(db, &member, false)?;
            let listed = expired_member.list(db)?;
            assert_eq!(listed["writable"], false);
            assert_eq!(listed["shared"].as_array().unwrap().len(), 1);
            assert_eq!(book.authorize(db, &member, false).unwrap_err().status, 403);
            let context = ResumeContext::Human("one".into());
            book.authorize(db, &context, true)?;
            assert_eq!(book.list(db)?["writable"], true);
            for (root, row) in [
                (book.private(), &initial["private"][0]),
                (book.shared(), &published["shared"][0]),
            ] {
                let key = format!("{root}cost");
                let deadline = row["expiresAt"].as_i64().unwrap();
                assert!(db.kv_as_at::<Value>(&key, deadline - 1)?.is_some());
                assert!(db.kv_as_at::<Value>(&key, deadline)?.is_none());
            }
            let mut chat = db.conversation("chat")?.unwrap();
            chat.lifecycle = ConversationLifecycle::Deleted;
            db.save_conversation(&chat)?;
            assert_eq!(book.authorize(db, &context, false).unwrap_err().status, 404);
            forget(db, "chat")?;
            assert!(db.keys(&prefix("chat"))?.is_empty());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_decision_is_on_the_block_revision_the_view_discussed() {
    let (_root, store) = fixture().await;
    let mut publish = write("publish", 0, "Recommendation");
    publish["blockRevision"] = "r1".into();
    let published = change(&store, "one", publish).await.unwrap();
    assert_eq!(published["shared"][0]["blockRevision"], "r1");

    // A later message reused the block ID with another recommendation.
    let mut later = write("decide", revision(&published), "Approved");
    later["blockRevision"] = "r2".into();
    let refused = change(&store, "two", later).await.unwrap_err();
    assert_eq!(refused.status, 409);

    let mut current = write("decide", revision(&published), "Approved");
    current["blockRevision"] = "r1".into();
    let decided = change(&store, "two", current).await.unwrap();
    assert_eq!(decided["shared"][0]["decision"]["text"], "Approved");
}

#[tokio::test]
async fn a_member_without_the_agent_removes_only_their_own_content() {
    let (_root, store) = fixture().await;
    let member = || Notebook::new("chat", "two", true);
    // Saved and published while the member still used the chat's agent.
    let saved = change(&store, "two", save(0)).await.unwrap();
    let published = change(&store, "two", write("publish", 0, "Excerpt"))
        .await
        .unwrap();
    let comment = write("comment", revision(&published), "More");
    assert_eq!(
        apply(&store, member(), comment).await.unwrap_err().status,
        403
    );
    let revoked = apply(&store, member(), command("revoke", revision(&published)))
        .await
        .unwrap();
    assert_eq!(revoked["shared"], json!([]));
    let deleted = apply(&store, member(), command("delete", revision(&saved)))
        .await
        .unwrap();
    assert_eq!(deleted["private"], json!([]));
}

#[tokio::test]
async fn deleting_an_agent_conversation_forgets_its_private_views_elsewhere() {
    let (_root, store) = fixture().await;
    change(&store, "agent:helper", save(0)).await.unwrap();
    change(
        &store,
        "agent:helper",
        write("publish", 0, "Shared by the agent"),
    )
    .await
    .unwrap();
    change(&store, "one", save(0)).await.unwrap();
    store
        .transaction(|db| {
            let agent = Notebook::new("chat", "agent:helper", false);
            let person = Notebook::new("chat", "one", false);
            let receipts = format!("{}receipt:{}:", prefix("chat"), agent.account_key);
            assert_eq!(db.keys(&agent.private())?.len(), 1);
            assert!(!db.keys(&receipts)?.is_empty());
            forget(db, "helper")?;
            assert!(db.keys(&agent.private())?.is_empty());
            assert!(db.keys(&receipts)?.is_empty());
            assert_eq!(db.keys(&person.private())?.len(), 1);
            assert_eq!(db.keys(&agent.shared())?.len(), 1);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn sharing_never_accepts_unreviewed_state_and_private_views_are_bounded() {
    let (_root, store) = fixture().await;
    let mut publication = write("publish", 0, "Excerpt");
    publication["values"] = json!({ "private": "do not share" });
    assert!(Mutation::parse(publication).is_err());
    let mut invalid = save(0);
    invalid["blockId"] = "other".into();
    assert_eq!(
        change(&store, "one", invalid).await.unwrap_err().status,
        400
    );
    let mut too_long = save(0);
    too_long["days"] = 91.into();
    assert_eq!(
        change(&store, "one", too_long).await.unwrap_err().status,
        400
    );
    let request = write("publish", 0, "Reviewed");
    let mut full = request.clone();
    for index in 0..LIMIT {
        full["requestId"] = id().into();
        full["blockId"] = format!("item{index}").into();
        change(&store, "one", full.clone()).await.unwrap();
    }
    assert_eq!(
        change(&store, "one", request.clone())
            .await
            .unwrap_err()
            .status,
        413
    );
    store
        .read_snapshot(move |db| {
            assert!(db.kv(&format!("{}shared:cost", prefix("chat")))?.is_none());
            let marker = format!(
                "{}receipt:{}:{}",
                prefix("chat"),
                crate::auth::digest("one"),
                text(&request, "requestId")
            );
            assert!(db.kv(&marker)?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn private_views_are_bounded_and_the_crossing_save_rolls_back() {
    let (_root, store) = fixture().await;
    let view = |block: &str| {
        let mut args = save(0);
        let mut source: Value = serde_json::from_str(text(&args, "source")).unwrap();
        source["id"] = block.into();
        args["blockId"] = block.into();
        args["source"] = source.to_string().into();
        args
    };
    let first = change(&store, "one", view("item0")).await.unwrap();
    for index in 1..LIMIT {
        change(&store, "one", view(&format!("item{index}")))
            .await
            .unwrap();
    }
    let crossing = view("cost");
    assert_eq!(
        change(&store, "one", crossing.clone())
            .await
            .unwrap_err()
            .status,
        413
    );
    let request = text(&crossing, "requestId").to_owned();
    store
        .read_snapshot(move |db| {
            let book = Notebook::new("chat", "one", false);
            assert!(db.kv(&format!("{}cost", book.private()))?.is_none());
            assert_eq!(db.keys(&book.private())?.len(), LIMIT);
            let marker = format!("{}receipt:{}:{request}", prefix("chat"), book.account_key);
            assert!(db.kv(&marker)?.is_none());
            Ok(())
        })
        .await
        .unwrap();

    // Another account's private views have their own bound.
    let other = change(&store, "two", view("cost")).await.unwrap();
    assert_eq!(other["private"].as_array().unwrap().len(), 1);

    // The refused request was not recorded, so it is not a replay once there is room.
    let mut remove = command("delete", revision(&first));
    remove["blockId"] = "item0".into();
    change(&store, "one", remove).await.unwrap();
    let saved = change(&store, "one", crossing).await.unwrap();
    assert_eq!(saved["receipt"]["replayed"], false);
    assert_eq!(saved["private"].as_array().unwrap().len(), LIMIT);
}

#[tokio::test]
async fn removing_a_view_that_is_already_gone_is_done_not_a_conflict() {
    let (_root, store) = fixture().await;
    let saved = change(&store, "one", save(0)).await.unwrap();
    let published = change(&store, "one", write("publish", 0, "Shared"))
        .await
        .unwrap();
    let listed_private = revision(&saved);
    let listed_shared = revision(&published);
    change(&store, "one", command("delete", listed_private))
        .await
        .unwrap();
    change(&store, "one", command("revoke", listed_shared))
        .await
        .unwrap();

    // Another device still lists the removed views and removes them again.
    for (op, listed) in [("delete", listed_private), ("revoke", listed_shared)] {
        let cmd = command(op, listed);
        let again = change(&store, "one", cmd.clone()).await.unwrap();
        assert_eq!(again["receipt"]["revision"], 0, "{op}");
        assert_eq!(again["receipt"]["replayed"], false, "{op}");
        assert_eq!(again["private"], json!([]), "{op}");
        assert_eq!(again["shared"], json!([]), "{op}");

        // Retrying the same requestId replays revision 0 even after a fresh view is saved.
        if op == "delete" {
            let saved_again = change(&store, "one", save(0)).await.unwrap();
            let replayed = change(&store, "one", cmd.clone()).await.unwrap();
            assert_eq!(replayed["receipt"]["revision"], 0);
            assert_eq!(replayed["receipt"]["replayed"], true);
            assert_eq!(replayed["private"].as_array().unwrap().len(), 1);
            // Reusing the same requestId for different content is a 409 conflict.
            let mut different = save(0);
            different["requestId"] = cmd["requestId"].clone();
            assert_eq!(
                change(&store, "one", different).await.unwrap_err().status,
                409
            );
            change(&store, "one", command("delete", revision(&saved_again)))
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn uppercase_and_lowercase_uuids_replay_as_the_same_request() {
    let (_root, store) = fixture().await;
    let mut first = save(0);
    let upper = text(&first, "requestId").to_ascii_uppercase();
    first["requestId"] = upper.clone().into();
    let saved = change(&store, "one", first.clone()).await.unwrap();
    assert_eq!(saved["receipt"]["replayed"], false);

    let mut lower = first;
    lower["requestId"] = upper.to_ascii_lowercase().into();
    let replayed = change(&store, "one", lower).await.unwrap();
    assert_eq!(replayed["receipt"]["replayed"], true);
    assert_eq!(
        replayed["receipt"]["revision"],
        saved["receipt"]["revision"]
    );

    // Resolve normalizes commentId before hashing as well.
    let published = change(&store, "one", write("publish", 0, "Shared"))
        .await
        .unwrap();
    let commented = change(
        &store,
        "one",
        write("comment", revision(&published), "Note"),
    )
    .await
    .unwrap();
    let comment_id = text(&commented["shared"][0]["comments"][0], "id").to_owned();
    let req = id();
    let resolve_upper = json!({
        "op": "resolve",
        "requestId": req.to_ascii_uppercase(),
        "blockId": "cost",
        "expectedRevision": revision(&commented),
        "commentId": comment_id.to_ascii_uppercase(),
    });
    let resolved = change(&store, "one", resolve_upper).await.unwrap();
    assert_eq!(resolved["receipt"]["replayed"], false);
    let resolve_lower = json!({
        "op": "resolve",
        "requestId": req.to_ascii_lowercase(),
        "blockId": "cost",
        "expectedRevision": revision(&commented),
        "commentId": comment_id.to_ascii_lowercase(),
    });
    let again = change(&store, "one", resolve_lower).await.unwrap();
    assert_eq!(again["receipt"]["replayed"], true);
}
