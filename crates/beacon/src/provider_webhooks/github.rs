use super::{ApiError, Event, Value, digest, header, invalid, refused, uuid};
use axum::http::HeaderMap;
use ring::hmac;
use serde_json::{Map, json};

pub(super) fn repository(value: &str) -> bool {
    value.len() <= 140
        && value.split_once('/').is_some_and(|(owner, name)| {
            !owner.is_empty()
                && !name.is_empty()
                && name != "."
                && name != ".."
                && owner
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        })
}

pub(super) struct Headers<'a> {
    signature: Vec<u8>,
    name: &'a str,
    id: &'a str,
}

pub(super) fn headers(headers: &HeaderMap) -> Result<Headers<'_>, ApiError> {
    let signature = header(headers, "x-hub-signature-256")
        .and_then(|header| header.strip_prefix("sha256="))
        .filter(|value| value.len() == 64)
        .and_then(|value| hex::decode(value).ok())
        .ok_or_else(refused)?;
    let name = header(headers, "x-github-event")
        .filter(|value| !value.is_empty() && value.len() <= 64)
        .ok_or_else(invalid)?;
    let id = header(headers, "x-github-delivery")
        .filter(|value| uuid(value))
        .ok_or_else(invalid)?;
    Ok(Headers {
        signature,
        name,
        id,
    })
}

pub(super) fn verify(
    headers: Headers<'_>,
    body: &[u8],
    secret: &str,
    authorized_repository: &str,
) -> Result<(String, String, Vec<Event>), ApiError> {
    let Headers {
        signature,
        name,
        id,
    } = headers;
    hmac::verify(
        &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
        body,
        &signature,
    )
    .map_err(|_| refused())?;
    let body: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
    let repository = body["repository"]["full_name"]
        .as_str()
        .filter(|value| repository(value))
        .ok_or_else(invalid)?;
    let canonical = repository.to_ascii_lowercase();
    if canonical != authorized_repository {
        return Err(refused());
    }
    let mut events = Vec::new();
    if let Some(mut payload) = project(name, &body) {
        if let Some(payload) = hint(name, &payload) {
            events.push(Event::GithubHint {
                name: name.into(),
                repository: repository.into(),
                payload,
            });
        }
        let hook = match name {
            "status" | "check_run" | "check_suite" => false,
            "pull_request" => pull_request_hook(&body),
            _ => true,
        };
        if hook {
            payload["receivedAt"] = json!(cairn_protocol::direct::unix_time());
            events.push(Event::Github {
                name: name.into(),
                repository: repository.into(),
                payload,
            });
        }
    }
    Ok((format!("github:{id}"), digest(&canonical), events))
}

// Pull request actions rules react to. Other edits stay CI hints only.
fn pull_request_hook(body: &Value) -> bool {
    match body["action"].as_str() {
        Some("opened" | "closed" | "reopened" | "synchronize") => true,
        Some("edited") => body["changes"]["base"].is_object(),
        _ => false,
    }
}

fn hint(name: &str, payload: &Value) -> Option<Value> {
    let hint = match name {
        "pull_request" => json!({"number":payload["number"]}),
        "workflow_run" => {
            json!({"workflow_run":object(&payload["workflow_run"], &["id", "head_sha"])})
        }
        "check_run" => json!({"check_run":object(&payload["check_run"], &["head_sha"])}),
        "check_suite" => json!({"check_suite":object(&payload["check_suite"], &["head_sha"])}),
        "status" => json!({"sha":payload["sha"]}),
        _ => return None,
    };
    Some(hint)
}

// Keep only fields consumed by rule payloads or matching an existing CI condition.
fn project(name: &str, body: &Value) -> Option<Value> {
    let action = body["action"].as_str().unwrap_or("");
    let pull_request_hook = name == "pull_request" && pull_request_hook(body);
    let fields = match (name, action) {
        ("push", "") => &["ref", "before", "after", "size"][..],
        ("create" | "delete", "") => &["ref", "ref_type"],
        ("pull_request", "synchronize") => &["number", "before", "after"],
        (
            "pull_request",
            "opened" | "closed" | "reopened" | "edited" | "ready_for_review" | "converted_to_draft",
        ) => &["number"],
        ("status", "") => &["sha"],
        ("pull_request_review", "submitted" | "dismissed" | "edited")
        | (
            "pull_request_review_comment" | "issue_comment" | "commit_comment" | "star",
            "created",
        )
        | ("issues", "opened" | "closed" | "reopened" | "labeled")
        | ("release", "published")
        | ("fork", "")
        | ("workflow_run" | "check_run" | "check_suite", "completed") => &[],
        _ => return None,
    };
    let mut payload = object(body, fields);
    if !action.is_empty() {
        payload.insert("action".into(), json!(action));
    }
    let documents: &[(&str, &[&str])] = match (name, action) {
        ("pull_request", "opened" | "closed" | "reopened") => &[(
            "pull_request",
            &[
                "number",
                "title",
                "html_url",
                "draft",
                "body",
                "merged",
                "merged_at",
                "created_at",
                "closed_at",
                "updated_at",
            ],
        )],
        // An update of either branch carries no description.
        ("pull_request", "synchronize" | "edited") if pull_request_hook => &[(
            "pull_request",
            &["number", "title", "html_url", "draft", "updated_at"],
        )],
        ("pull_request_review", _) => &[
            ("pull_request", &["number", "title", "html_url"]),
            ("review", &["state", "body", "html_url", "submitted_at"]),
        ],
        ("pull_request_review_comment", _) => &[
            ("pull_request", &["number", "html_url"]),
            (
                "comment",
                &["path", "line", "body", "html_url", "created_at"],
            ),
        ],
        ("issues", _) => &[
            (
                "issue",
                &[
                    "number",
                    "title",
                    "html_url",
                    "body",
                    "state_reason",
                    "created_at",
                    "closed_at",
                    "updated_at",
                ],
            ),
            ("label", &["name"]),
        ],
        ("issue_comment", _) => &[
            ("issue", &["number", "title"]),
            ("comment", &["body", "html_url", "created_at"]),
        ],
        ("commit_comment", _) => &[(
            "comment",
            &["path", "body", "html_url", "commit_id", "created_at"],
        )],
        ("release", _) => &[(
            "release",
            &[
                "tag_name",
                "name",
                "prerelease",
                "body",
                "html_url",
                "published_at",
            ],
        )],
        ("fork", _) => &[("forkee", &["full_name"])],
        ("workflow_run", _) => &[(
            "workflow_run",
            &[
                "id",
                "run_attempt",
                "name",
                "status",
                "conclusion",
                "head_sha",
                "head_branch",
                "html_url",
                "updated_at",
                "event",
            ],
        )],
        ("check_suite", _) => &[("check_suite", &["head_sha"])],
        ("check_run", _) => &[("check_run", &["head_sha"])],
        _ => &[],
    };
    let hint_only = match (name, action) {
        ("status" | "check_run" | "check_suite", _) => true,
        ("pull_request", _) => !pull_request_hook,
        _ => false,
    };
    if !hint_only {
        payload.insert("sender".into(), json!(object(&body["sender"], &["login"])));
    }
    for (field, keys) in documents {
        let source = &body[*field];
        if !source.is_object() {
            continue;
        }
        let mut item = object(source, keys);
        let children: &[(&str, &[&str])] = match (name, *field) {
            ("pull_request", "pull_request") => &[
                ("user", &["login"]),
                ("base", &["ref", "sha"]),
                ("head", &["ref", "sha"]),
            ],
            ("issues", "issue") => &[("user", &["login"])],
            ("issue_comment", "issue") => &[("pull_request", &[])],
            ("workflow_run", "workflow_run") => {
                &[("actor", &["login"]), ("triggering_actor", &["login"])]
            }
            _ => &[],
        };
        for (child, keys) in children {
            if source[*child].is_object() {
                item.insert((*child).into(), json!(object(&source[*child], keys)));
            }
        }
        let array = match (name, *field) {
            ("issues", "issue") => Some(("labels", "name", 50)),
            ("workflow_run", "workflow_run") => Some(("pull_requests", "number", 30)),
            _ => None,
        };
        if let Some((child, key, max)) = array
            && let Some(values) = source[child].as_array()
        {
            item.insert(
                child.into(),
                json!(
                    values
                        .iter()
                        .take(max)
                        .map(|value| object(value, &[key]))
                        .collect::<Vec<_>>()
                ),
            );
        }
        payload.insert((*field).into(), Value::Object(item));
    }
    if pull_request_hook && action == "edited" {
        let base = &body["changes"]["base"];
        payload.insert(
            "changes".into(),
            json!({"base": {
                "ref": object(&base["ref"], &["from"]),
                "sha": object(&base["sha"], &["from"]),
            }}),
        );
    }
    if name == "push"
        && let Some(commits) = body["commits"].as_array()
    {
        if commits.len() < 2048 {
            payload.insert("size".into(), json!(commits.len()));
        } else if !payload.contains_key("size") {
            // GitHub caps this list at 2,048. Nonzero detail still has value, but
            // a possibly truncated list is not an exact count.
            payload.insert("commitCountUnknown".into(), json!(true));
        }
        payload.insert(
            "commits".into(),
            json!(
                commits
                    .iter()
                    .take(20)
                    .map(|commit| {
                        let mut item = object(commit, &["id", "message"]);
                        item.insert("author".into(), json!(object(&commit["author"], &["name"])));
                        item
                    })
                    .collect::<Vec<_>>()
            ),
        );
    }
    Some(Value::Object(payload))
}

fn object(value: &Value, fields: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|&name| {
            let val = value.get(name)?;
            let val = match val {
                Value::String(s) => {
                    let max = match name {
                        "body" => 4000,
                        "message" => 500,
                        "html_url" => 2000,
                        _ => 1000,
                    };
                    let mut end = s.len().min(max);
                    while !s.is_char_boundary(end) {
                        end -= 1;
                    }
                    json!(&s[..end])
                }
                Value::Bool(_) | Value::Number(_) => val.clone(),
                _ => return None,
            };
            Some((name.into(), val))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELIVERIES: &str = "tests/fixtures/github/pull-request-conflicts.json";

    /// Signs each representative delivery as GitHub does and checks what Beacon forwards.
    /// `CAIRN_UPDATE_FIXTURES=1` records the current projections for review instead.
    #[test]
    fn representative_pull_request_deliveries_forward_only_their_rule_fields() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(DELIVERIES);
        let mut fixture: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let secret = "fixture-signing-secret";
        let update = std::env::var_os("CAIRN_UPDATE_FIXTURES").is_some();
        for delivery in fixture["deliveries"].as_array_mut().unwrap() {
            let body = delivery["body"].to_string();
            let signature = hmac::sign(
                &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
                body.as_bytes(),
            );
            let mut map = HeaderMap::new();
            map.insert(
                "x-hub-signature-256",
                format!("sha256={}", hex::encode(signature))
                    .parse()
                    .unwrap(),
            );
            map.insert(
                "x-github-event",
                delivery["name"].as_str().unwrap().parse().unwrap(),
            );
            map.insert(
                "x-github-delivery",
                delivery["id"].as_str().unwrap().parse().unwrap(),
            );
            let headers = headers(&map).ok().expect("GitHub headers");
            let (id, _, events) = verify(headers, body.as_bytes(), secret, "octo/app")
                .ok()
                .expect("a signed delivery");
            assert_eq!(id, format!("github:{}", delivery["id"].as_str().unwrap()));

            // Every pull request delivery still hints CI waits, rule event or not.
            let hinted = events
                .iter()
                .any(|event| matches!(event, Event::GithubHint { .. }));
            assert_eq!(
                hinted,
                delivery["name"] == "pull_request",
                "{}",
                delivery["note"]
            );
            let forwarded = events.into_iter().find_map(|event| match event {
                Event::Github {
                    name,
                    repository,
                    mut payload,
                } => {
                    assert_eq!(
                        (name.as_str(), repository.as_str()),
                        (delivery["name"].as_str().unwrap(), "octo/app")
                    );
                    assert!(payload["receivedAt"].as_u64().is_some());
                    payload.as_object_mut().unwrap().remove("receivedAt");
                    Some(payload)
                }
                _ => None,
            });
            let forwarded = forwarded.unwrap_or(Value::Null);
            if update {
                delivery["forwarded"] = forwarded;
                continue;
            }
            assert_eq!(forwarded, delivery["forwarded"], "{}", delivery["note"]);
            let encoded = forwarded.to_string();
            for private in [
                "private-label",
                "octo@example.test",
                "avatars",
                "Private application",
            ] {
                assert!(!encoded.contains(private), "{private} in {encoded}");
            }
            // Only an opened, closed or reopened pull request carries its description.
            if matches!(forwarded["action"].as_str(), Some("synchronize" | "edited")) {
                assert!(!encoded.contains("Private description"), "{encoded}");
            }
        }
        if update {
            let mut encoded = serde_json::to_string_pretty(&fixture).unwrap();
            encoded.push('\n');
            std::fs::write(&path, encoded).unwrap();
        }
    }

    #[test]
    fn comment_and_review_projections_omit_unrelated_repository_content() {
        let review = project(
            "pull_request_review",
            &json!({
                "action": "submitted",
                "sender": {"login": "ada", "email": "unused"},
                "pull_request": {
                    "number": 12, "title": "Title", "body": "private description",
                    "base": {"ref": "private-ref"}, "user": {"login": "other"},
                },
                "review": {"state": "approved", "body": "review text", "submitted_at": "timestamp"},
                "issue": {"body": "unrelated description"},
            }),
        )
        .unwrap();
        assert_eq!(
            review,
            json!({
                "action": "submitted",
                "sender": {"login": "ada"},
                "pull_request": {"number": 12, "title": "Title"},
                "review": {"state": "approved", "body": "review text", "submitted_at": "timestamp"},
            })
        );
        let comment = project(
            "issue_comment",
            &json!({
                "action": "created",
                "issue": {
                    "number": 12, "title": "Title", "body": "private description",
                    "labels": [{"name": "private label"}], "pull_request": {"url": "unused"},
                },
                "comment": {"body": "comment text", "created_at": "timestamp", "commit_id": "unused"},
                "commits": [{"message": "unrelated content"}],
            }),
        )
        .unwrap();
        assert_eq!(
            comment,
            json!({
                "action": "created",
                "sender": {},
                "issue": {"number": 12, "title": "Title", "pull_request": {}},
                "comment": {"body": "comment text", "created_at": "timestamp"},
            })
        );
    }
}
