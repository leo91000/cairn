use super::*;
use crate::{native::policy::Origin, store::Store};

pub(super) fn fixture(db: &Db<'_>) -> Result<cairn_contracts::Project> {
    let agent = id();
    db.save_agent(&crate::agent_fixture::profile(json!({
        "id": agent,
        "access": { "projects": null }
    }))?)?;
    db.save_conversation_boundary(&json!({
        "id": "chat",
        "agentId": agent,
        "title": "Review"
    }))?;
    db.save_project(
        &serde_json::from_value(json!({
            "id": id(),
            "name": "Fixture",
            "path": "/checkout",
            "origin": "",
            "createdAt": 1,
            "revision": id(),
        }))?,
        None,
    )
}

fn change(path: &str, identity: &str, lines: Value) -> Change {
    let mut value = json!({
        "path": path,
        "fingerprint": identity.repeat(64),
        "kind": "modified",
        "added": 1,
        "removed": 1,
        "binary": false,
        "truncated": false,
    });
    value["lines"] = lines;
    serde_json::from_value(value).unwrap()
}

pub(super) fn snapshot(
    db: &Db<'_>,
    project: &cairn_contracts::Project,
    files: Vec<Change>,
) -> Result<String> {
    let view = Comparison {
        kind: "turn".into(),
        base: Some("a".repeat(40)),
        head: Some("b".repeat(40)),
        warnings: vec![],
        files,
    };
    validate(&view)?;
    save(db, "chat", &id(), project, "completed", view)?;
    Ok(revisions(db, "chat")?.remove(0).revision.revision)
}

fn request(action: &str, revision: &str, mut input: Value) -> Value {
    input["chatId"] = "chat".into();
    input["revision"] = revision.into();
    input["action"] = action.into();
    input
}

fn write(db: &Db<'_>, action: &str, revision: &str, input: Value) -> Result<Value> {
    update(
        db,
        &request(action, revision, input),
        "a",
        &Origin::Human("a".into()),
    )
}

fn draft(path: &str, side: &str, line: u32) -> Value {
    json!({
        "path": path,
        "line": line,
        "side": side,
        "comment": format!("Check {path} {side}"),
        "id": id(),
    })
}

#[tokio::test]
async fn batches_are_personal_atomic_and_idempotent() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let revision = snapshot(
                db,
                &project,
                vec![
                    change(
                        "a",
                        "1",
                        json!([
                            {"oldLine": 7, "text": "old $deploy `value`"},
                            {"newLine": 10, "text": "let token = caller.clone();"},
                        ]),
                    ),
                    change("b", "2", json!([{"newLine": 1, "text": "another"}])),
                ],
            )?;
            let mut unsafe_draft = draft("a", "old", 7);
            unsafe_draft["comment"] = "MY_SECRET=synthetic-password".into();
            let error = write(db, "draft", &revision, unsafe_draft).unwrap_err();
            assert_eq!(error.code.as_deref(), Some("sensitive_text"));
            assert!(!error.message.contains("synthetic"));

            let first = draft("a", "old", 7);
            let one = write(db, "draft", &revision, first.clone())?;
            assert_eq!(one, write(db, "draft", &revision, first.clone())?);
            assert!(write(db, "draft", &revision, draft("a", "new", 7)).is_err());
            write(db, "draft", &revision, draft("a", "new", 10))?;
            let all = write(db, "draft", &revision, draft("b", "new", 1))?;
            assert_eq!(all["drafts"][1]["excerpt"], "let token = caller.clone();");
            let read_mark = write(db, "mark", &revision, json!({"path": "b", "read": true}))?;
            assert_eq!(read_mark["files"][1]["read"], true);
            for account in [Some("b"), None] {
                let other = read(db, &request("open", &revision, json!({})), account)?;
                assert_eq!(other["drafts"], json!([]));
                assert_eq!(other["files"][1]["read"], false);
            }
            assert!(write(db, "send", &revision, json!({"version": one["version"]})).is_err());
            for _ in 0..2 {
                let sent = write(db, "send", &revision, json!({"version": all["version"]}))?;
                assert_eq!(sent["drafts"], json!([]));
            }
            // The first save response was lost. A second client sent the batch.
            assert!(write(db, "draft", &revision, first).is_err());
            let removed = draft("b", "new", 1);
            write(db, "draft", &revision, removed.clone())?;
            write(db, "remove", &revision, json!({"id": removed["id"]}))?;
            assert!(write(db, "draft", &revision, removed).is_err());
            let after = read(db, &request("open", &revision, json!({})), Some("a"))?;
            assert_eq!(after["drafts"], json!([]));
            let messages = db.conversation_messages("chat")?;
            assert_eq!(messages.len(), 1);
            assert!(crate::skills::mentions(&messages[0].text, &["deploy"]).is_empty());
            let (_, body) = messages[0].text.split_once("\n\n").unwrap();
            let body: Value = serde_json::from_str(body)?;
            assert_eq!(body["annotations"].as_array().unwrap().len(), 3);
            assert_eq!(body["annotations"][0]["excerpt"], "old $deploy `value`");
            assert_eq!(body["annotations"][1]["line"], 10);
            assert_eq!(body["annotations"][1]["side"], "new");
            assert_eq!(body["annotations"][1]["excerpt"], "[redacted]");
            assert!(!messages[0].text.contains("caller.clone"));
            assert_eq!(body["annotations"][2]["path"], "b");
            let retry = || write(db, "send", &revision, json!({"version": all["version"]}));
            let original = &messages[0];
            let mut edited = original.clone();
            edited.text = "A replacement from a second device".into();
            db.save_message(&edited)?;
            assert!(retry().is_err());

            edited.text.clone_from(&original.text);
            edited.status = cairn_contracts::MessageStatus::Cancelled;
            db.save_message(&edited)?;
            assert!(retry().is_err());

            db.0.execute("DELETE FROM chat_messages WHERE id=?", [&original.id])?;
            assert!(retry().is_err());
            let mut replacement = original.clone();
            replacement.created_at += 1;
            db.save_message(&replacement)?;
            assert!(retry().is_err());
            assert_eq!(db.conversation_messages("chat")?.len(), 1);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn project_metadata_edits_keep_reviews_but_checkout_replacements_isolate_them() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let files = || vec![change("a", "1", json!([{"newLine": 1, "text": "line"}]))];
            let revision = snapshot(db, &project, files())?;
            let saved = write(db, "draft", &revision, draft("a", "new", 1))?;
            write(db, "mark", &revision, json!({"path": "a", "read": true}))?;
            db.0.execute(
                "INSERT INTO review_baselines VALUES('chat',?,?,'turn','key',NULL)",
                params![project.id.to_string(), project.revision],
            )?;

            let mut renamed = project.clone();
            renamed.settings.description = "Revised description".into();
            renamed.settings.name = "Renamed".into();
            renamed.revision = id();
            db.save_project(&renamed, Some(&project.revision))?;
            assert!(matches_grant(&renamed, &json!(project)));
            let open = |revision: &str| read(db, &request("open", revision, json!({})), Some("a"));
            let original = open(&revision)?;
            assert_eq!(original["revision"]["projectName"], "Renamed");
            assert_eq!(original["drafts"], saved["drafts"]);
            assert_eq!(original["version"], saved["version"]);
            assert_eq!(original["files"][0]["read"], true);
            let baseline: String = db.0.query_row(
                "SELECT project_revision FROM review_baselines WHERE snapshot='key'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(baseline, renamed.revision);
            let next = snapshot(db, &renamed, files())?;
            assert_eq!(open(&next)?["drafts"], saved["drafts"]);

            let mut replacement = renamed.clone();
            replacement.origin = "https://example.test/other.git".into();
            replacement.revision = id();
            db.save_project(&replacement, Some(&renamed.revision))?;
            assert!(!matches_grant(&replacement, &json!(renamed)));
            assert!(open(&revision).is_err());
            assert!(open(&next).is_err());
            let fresh = open(&snapshot(db, &replacement, files())?)?;
            assert_eq!(fresh["drafts"], json!([]));
            assert_eq!(fresh["files"][0]["read"], false);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn read_marks_follow_complete_patches_but_drafts_verify_whole_files() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            // An upstream edit outside the hunk changes both blob IDs and
            // introduces a second occurrence of the line under review.
            let files = |identity: &str, unique: bool, offset: u32| {
                let lines = json!([
                    {"oldLine": 19 + offset, "newLine": 19 + offset, "text": "context"},
                    {"newLine": 20 + offset, "text": "line", "newUnique": unique}
                ]);
                let mut binary = change("b", identity, json!([]));
                binary.file.binary = true;
                let mut truncated = change("c", identity, lines.clone());
                truncated.file.truncated = true;
                vec![change("a", identity, lines), binary, truncated]
            };
            let first = snapshot(db, &project, files("1", true, 0))?;
            for path in ["a", "b", "c"] {
                write(db, "mark", &first, json!({"path": path, "read": true}))?;
            }
            write(db, "draft", &first, draft("a", "new", 20))?;
            let next = snapshot(db, &project, files("2", false, 1))?;
            prune(db, "chat")?;
            let current = read(db, &request("open", &next, json!({})), Some("a"))?;
            assert_eq!(current["files"][0]["read"], true);
            assert_eq!(current["files"][1]["read"], false);
            assert_eq!(current["files"][2]["read"], false);
            assert_eq!(current["drafts"][0]["stale"], true);

            // The same shifted patch is now beyond the preview budget.
            let mut limited = files("2", false, 1);
            limited[0].file.truncated = true;
            limited[0].lines.clear();
            let preview = snapshot(db, &project, limited)?;
            let is_read = |revision: &str| -> Result<bool> {
                let current = read(db, &request("open", revision, json!({})), Some("a"))?;
                Ok(current["files"][0]["read"] == true)
            };
            assert!(is_read(&preview)?);
            write(db, "mark", &preview, json!({"path": "a", "read": false}))?;
            assert!(!is_read(&next)?);
            assert!(!is_read(&first)?);
            write(db, "mark", &first, json!({"path": "a", "read": true}))?;
            assert!(is_read(&preview)?);

            let mut split = files("3", false, 1);
            split[0].lines[1].line.new_line = Some(41);
            let changed = snapshot(db, &project, split)?;
            let current = read(db, &request("open", &changed, json!({})), Some("a"))?;
            assert_eq!(current["files"][0]["read"], false);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn read_marks_distinguish_repeated_hunks_but_follow_the_same_occurrence() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let edit = |identity, line: u32, occurrence: i32| {
                change(
                    "config",
                    identity,
                    json!([
                        {"oldLine": line, "text": "disabled", "oldOccurrence": occurrence},
                        {"newLine": line, "text": "enabled"}
                    ]),
                )
            };
            let first = snapshot(db, &project, vec![edit("1", 5, 0)])?;
            write(db, "mark", &first, json!({"path": "config", "read": true}))?;
            let second = snapshot(db, &project, vec![edit("2", 13, 1)])?;
            let open = |revision: &str| read(db, &request("open", revision, json!({})), Some("a"));
            assert_eq!(open(&second)?["files"][0]["read"], false);
            write(db, "mark", &second, json!({"path": "config", "read": true}))?;
            let shifted = snapshot(db, &project, vec![edit("3", 14, 1)])?;
            assert_eq!(open(&shifted)?["files"][0]["read"], true);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn read_marks_follow_mode_only_changes_and_exact_text_renames_across_rebases() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let files = |identity: &str, mode: &str, destination: &str| {
                let metadata = |path: &str| {
                    let mut item = change(path, identity, json!([]));
                    item.file.added = 0;
                    item.file.removed = 0;
                    item.file.old_mode = Some("100644".into());
                    item.file.new_mode = item.file.old_mode.clone();
                    item
                };
                let mut script = metadata("a");
                script.file.new_mode = Some(mode.into());
                let mut renamed = metadata(destination);
                renamed.file.kind = "renamed".into();
                renamed.file.old_path = Some("original".into());
                let mut binary = metadata("z");
                binary.file.binary = true;
                binary.file.new_mode = Some("100755".into());
                vec![script, renamed, binary]
            };
            let first = snapshot(db, &project, files("1", "100755", "b"))?;
            for path in ["a", "b", "z"] {
                write(db, "mark", &first, json!({"path": path, "read": true}))?;
            }

            let open = |revision: &str| read(db, &request("open", revision, json!({})), Some("a"));
            let rebased = snapshot(db, &project, files("2", "100755", "b"))?;
            let current = open(&rebased)?;
            assert_eq!(current["files"][0]["read"], true);
            assert_eq!(current["files"][1]["read"], true);
            assert_eq!(current["files"][2]["read"], false);

            let changed = snapshot(db, &project, files("3", "120000", "c"))?;
            let current = open(&changed)?;
            assert_eq!(current["files"][0]["read"], false);
            assert_eq!(current["files"][1]["read"], false);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn read_marks_survive_preview_limits_but_follow_mode_and_final_newline_changes() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let file = |identity: &str| {
                let mut item = change("a", identity, json!([{"newLine": 1, "text": "line"}]));
                item.file.new_mode = Some("100644".into());
                item
            };
            let mut limited = file("1");
            limited.file.truncated = true;
            limited.lines.clear();
            let first = snapshot(db, &project, vec![limited])?;
            write(db, "mark", &first, json!({"path": "a", "read": true}))?;
            let complete = snapshot(db, &project, vec![file("1")])?;
            let open = |revision: &str| read(db, &request("open", revision, json!({})), Some("a"));
            assert_eq!(open(&complete)?["files"][0]["read"], true);
            write(db, "mark", &complete, json!({"path": "a", "read": false}))?;
            assert_eq!(open(&first)?["files"][0]["read"], false);
            write(db, "mark", &complete, json!({"path": "a", "read": true}))?;
            db.0.execute("DELETE FROM review_revisions WHERE revision=?", [&complete])?;
            prune(db, "chat")?;
            assert_eq!(open(&first)?["files"][0]["read"], true);
            let mut executable = file("2");
            executable.file.new_mode = Some("100755".into());
            let next = snapshot(db, &project, vec![executable])?;
            assert_eq!(open(&next)?["files"][0]["read"], false);
            let mut unterminated = file("3");
            unterminated.file.new_no_newline = true;
            let next = snapshot(db, &project, vec![unterminated])?;
            assert_eq!(open(&next)?["files"][0]["read"], false);
            Ok(())
        })
        .await
        .unwrap();
}

#[test]
fn configured_secrets_mask_free_text_without_corrupting_review_metadata() {
    let file = |path: &str| {
        json!({
            "kind": "modified",
            "path": path,
            "fingerprint": "8080".repeat(16),
            "newMode": "100644",
            "added": 1,
            "removed": 0,
            "binary": false,
            "truncated": false,
            "lines": [{"newLine": 1, "text": "local:8080"}],
        })
    };
    let mut frame = json!({
        "kind": "local",
        "base": "8080".repeat(10),
        "head": "b".repeat(40),
        "warnings": ["local warning"],
        "files": [file("visible"), file("local.txt"), file("nested/.ACP/private")],
    });
    frame["comparisons"] = json!([frame.clone()]);
    let secrets = ["local", "8080", "100644", "modified"].map(String::from);
    let views = comparisons(frame.clone(), &secrets).unwrap();
    assert_eq!(views.len(), 4);
    for kind in ["local", "turn"] {
        let view = views.iter().find(|view| view.kind == kind).unwrap();
        assert_eq!(view.files.len(), 1);
        assert_eq!(view.files[0].file.path, "visible");
        assert_eq!(view.files[0].file.kind, "modified");
        assert_eq!(view.files[0].lines[0].text, "[redacted]:[redacted]");
        assert_eq!(view.warnings[0], "[redacted] warning");
        assert_eq!(view.base, Some("8080".repeat(10)));
    }

    let views = comparisons(frame, &["b".repeat(40)]).unwrap();
    assert!(views.iter().all(|v| v.head.is_none() && v.files.is_empty()));
}

#[tokio::test]
async fn expanding_redactions_retain_the_rest_of_every_comparison() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let file = |path: &str, body: &str| {
                json!({
                    "path": path,
                    "fingerprint": "a".repeat(64),
                    "kind": "modified",
                    "added": 2,
                    "removed": 0,
                    "binary": false,
                    "truncated": false,
                    "lines": [
                        {"newLine": 1, "text": "first"},
                        {"newLine": 2, "text": body}
                    ],
                })
            };
            let large = format!("Bearer x {}", "a".repeat(8182));
            assert_eq!(large.len(), 8191);
            assert!(run_output::redact(&large, &[]).len() > 8192);
            let comparison = |kind: &str| {
                json!({
                    "kind": kind,
                    "base": "b".repeat(40),
                    "head": "c".repeat(40),
                    "warnings": [],
                    "files": [
                        file("a", &large),
                        file("b", "unchanged preview"),
                        file("Bearer x", "omit"),
                        file("Bearer y", "omit")
                    ]
                })
            };
            let mut frame = comparison("turn");
            frame["comparisons"] = json!([
                comparison("local"),
                comparison("branch"),
                comparison("commit")
            ]);
            for view in comparisons(frame, &[])? {
                save(db, "chat", "one", &project, "completed", view)?;
            }

            let entries = revisions(db, "chat")?;
            assert_eq!(entries.len(), 4);
            for entry in entries {
                let files = entry.files(db, "chat", None)?;
                assert_eq!(files.len(), 2);
                assert!(files[0].truncated);
                assert!(!files[1].truncated);
                let clipped = entry.lines(db, "a")?;
                assert_eq!(clipped.len(), 1);
                assert_eq!(clipped[0].text, "first");
                assert_eq!(entry.lines(db, "b")?[1].text, "unchanged preview");
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn different_masked_lines_cannot_inherit_a_comment() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let masked = |identity, text: &str, number| {
                let lines = json!([{"newLine": number, "text": text, "newUnique": true}]);
                change("a", identity, run_output::payload(&lines, &[]))
            };
            let first = snapshot(db, &project, vec![masked("1", "accessToken=first", 1)])?;
            write(db, "draft", &first, draft("a", "new", 1))?;
            let next = snapshot(db, &project, vec![masked("2", "accessToken=second", 2)])?;
            let current = read(db, &request("open", &next, json!({})), Some("a"))?;
            let draft = &current["drafts"][0];
            assert_eq!(draft["excerpt"], "accessToken=[redacted]");
            assert_eq!(draft["stale"], true);
            assert_eq!(draft["line"], 1);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn only_unique_anchors_move_and_only_changed_files_reopen() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let unchanged = || change("b", "2", json!([{"newLine": 1, "text": "kept"}]));
            let first = snapshot(
                db,
                &project,
                vec![
                    change(
                        "a",
                        "1",
                        json!([
                            {"newLine": 1, "text": "move", "newUnique": true},
                            {"newLine": 2, "text": "gone"},
                            {"newLine": 3, "text": "duplicate"},
                            {"newLine": 4, "text": "hidden duplicate", "newUnique": true},
                            {"newLine": 5, "text": "repeated at source"},
                        ]),
                    ),
                    unchanged(),
                ],
            )?;
            for path in ["a", "b"] {
                write(db, "mark", &first, json!({"path": path, "read": true}))?;
            }
            for n in 1..=5 {
                write(db, "draft", &first, draft("a", "new", n))?;
            }
            let next = snapshot(
                db,
                &project,
                vec![
                    change(
                        "a",
                        "3",
                        json!([
                            {"newLine": 1, "text": "duplicate"},
                            {"newLine": 2, "text": "duplicate"},
                            {"newLine": 5, "text": "move", "newUnique": true},
                            {"newLine": 12, "text": "hidden duplicate"},
                            {"newLine": 13, "text": "repeated at source", "newUnique": true},
                        ]),
                    ),
                    {
                        let mut b = unchanged();
                        b.file.truncated = true;
                        b.file.added = 0;
                        b
                    },
                ],
            )?;
            let current = read(db, &request("open", &next, json!({})), Some("a"))?;
            assert_eq!(current["files"][0]["read"], false);
            assert_eq!(current["files"][1]["read"], true);
            assert_eq!(current["drafts"][0]["line"], 5);
            assert_eq!(current["drafts"][0]["moved"], true);
            assert_eq!(current["drafts"][1]["stale"], true);
            assert_eq!(current["drafts"][1]["excerpt"], "gone");
            assert_eq!(current["drafts"][2]["stale"], true);
            assert_eq!(current["drafts"][3]["stale"], true);
            assert_eq!(current["drafts"][4]["stale"], true);
            assert!(current["drafts"][0].get("unique").is_none());
            assert!(write(db, "send", &next, json!({"version": current["version"]})).is_err());
            assert!(read(db, &request("guide", &first, json!({})), None).is_err());
            let guide = read(db, &request("guide", &next, json!({})), None)?;
            assert_eq!(guide["revision"]["revision"], next);
            assert!(text(&guide, "guide").contains("a:1"));
            let mut agent = db
                .agent_snapshot(&db.conversation("chat")?.unwrap().agent_id)?
                .unwrap();
            agent["access"]["projects"] = json!([]);
            db.save_agent(&serde_json::from_value(agent)?)?;
            assert!(revisions(db, "chat")?.is_empty());
            assert!(read(db, &request("open", &next, json!({})), Some("a")).is_err());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn opening_metadata_never_loads_patch_bodies_and_pages_have_exact_offsets() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let lines: Vec<_> = (1..=401)
                .map(|n| json!({"newLine": n, "text": "large patch body"}))
                .collect();
            let revision = snapshot(db, &project, vec![change("a", "1", json!(lines))])?;
            let metadata = read(db, &request("open", &revision, json!({})), None)?;
            assert!(!metadata.to_string().contains("large patch body"));
            let mut cursor = 0;
            loop {
                let page = read(
                    db,
                    &request("file", &revision, json!({"path": "a", "offset": cursor})),
                    None,
                )?;
                assert_eq!(page["lines"][0]["newLine"], cursor + 1);
                cursor += page["lines"].as_array().unwrap().len();
                if page["nextOffset"].is_null() {
                    break;
                }
                assert_eq!(page["nextOffset"], cursor);
            }
            assert_eq!(cursor, 401);
            Ok(())
        })
        .await
        .unwrap();
}

#[test]
fn upgrade_from_schema_53_preserves_conversations() {
    let root = tempfile::tempdir().unwrap();
    drop(Store::open(root.path()).unwrap());
    let file = root.path().join("manager.db");
    let connection = rusqlite::Connection::open(&file).unwrap();
    fixture(&Db(&connection)).unwrap();
    connection
        .execute_batch(include_str!("../../tests/fixtures/recreate-schema-54.sql"))
        .unwrap();
    connection
        .execute_batch(
            "DROP TABLE review_baselines; DROP TABLE review_files; DROP TABLE review_batches;
             DROP TABLE review_marks; DROP TABLE review_revisions; PRAGMA user_version=53;",
        )
        .unwrap();
    drop(connection);
    drop(Store::open(root.path()).unwrap());
    let connection = rusqlite::Connection::open(file).unwrap();
    assert!(connection.table_exists(None, "review_revisions").unwrap());
    assert!(
        connection
            .table_exists(None, "conversation_groups")
            .unwrap()
    );
    assert_eq!(
        Db(&connection).conversation("chat").unwrap().unwrap().title,
        "Review"
    );
}

#[tokio::test]
async fn missed_and_failed_final_captures_preserve_evidence_without_authorizing_guides() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            let unavailable =
                || comparisons(json!({"files": [], "warnings": ["No checkout"]}), &[]);
            let sample = || Comparison {
                kind: "local".into(),
                base: Some("a".repeat(40)),
                head: Some("a".repeat(40)),
                files: vec![change(
                    "src/lib.rs",
                    "1",
                    json!([{"newLine": 1, "text": "kept"}]),
                )],
                warnings: vec![],
            };
            save(db, "chat", "one", &project, "completed", sample())?;
            let original = revisions(db, "chat")?.remove(0);
            original.require_current()?;
            for view in unavailable()? {
                save(db, "chat", "two", &project, "failed", view)?;
            }
            let entries = revisions(db, "chat")?;
            assert_eq!(entries.len(), 5);
            assert!(entries.iter().all(|item| item.require_current().is_err()));
            for turn in ["three", "four"] {
                save(db, "chat", turn, &project, "partial", sample())?;
                let partial = revisions(db, "chat")?.remove(0);
                assert!(
                    write(
                        db,
                        "draft",
                        &partial.revision.revision,
                        draft("src/lib.rs", "new", 1)
                    )
                    .is_err()
                );
                if turn == "three" {
                    settle(db, "chat", cairn_contracts::RunStatus::Interrupted)?;
                } else {
                    for status in ["partial", "failed"] {
                        for view in unavailable()? {
                            save(db, "chat", turn, &project, status, view)?;
                        }
                    }
                }
                let entries = revisions(db, "chat")?;
                let mut matching = entries
                    .iter()
                    .filter(|s| s.revision.turn_id == turn && s.revision.kind == "local");
                let item = matching.next().unwrap();
                assert!(matching.next().is_none());
                assert!(item.require_current().is_err());
                assert_eq!(
                    item.revision.status,
                    if turn == "three" {
                        "interrupted"
                    } else {
                        "failed"
                    }
                );
                assert!(!item.revision.warnings.is_empty());
                assert_eq!(item.lines(db, "src/lib.rs")?[0].text, "kept");
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn late_worker_failure_supersedes_only_the_current_turn() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let project = fixture(db)?;
            snapshot(db, &project, vec![])?;
            snapshot(db, &project, vec![])?;
            let current = revisions(db, "chat")?.remove(0);
            db.0.execute(
                "UPDATE review_revisions SET metadata=json_set(metadata,'$.status','interrupted') WHERE revision=?",
                [&current.revision.revision],
            )?;
            let boundary = json!({"chatExecution": {"messageId": current.revision.turn_id}});
            db.0.execute(
                "INSERT INTO conversation_executions(chat_id,status,created_at,recovery_pending,
             resume_available,resume_count,boundary) VALUES('chat','succeeded',1,0,1,0,?)",
                [boundary.to_string()],
            )?;
            db.change_run(
                "chat",
                crate::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Failed),
                    ..Default::default()
                },
            )?;
            let entries = revisions(db, "chat")?;
            assert_eq!(entries[0].revision.status, "failed");
            assert_eq!(entries[1].revision.status, "completed");
            Ok(())
        })
        .await
        .unwrap();
}
