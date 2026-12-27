//! Expiring bearer links. The installation retains content; Beacon only relays it.
use crate::{
    capabilities::{ResumeContext, conversations::ChatOperationId},
    config::{id, now},
    error::{Error, Result, required},
    service::Service,
    skills::lifecycle::Authority,
    store::Db,
    validation::uuid,
};
use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, header::CONTENT_TYPE},
    response::{Html, IntoResponse, Response},
};
use cairn_contracts::{
    ChatInput, ChatShare, ConversationLifecycle, Deliverable, SetChatShareInput,
    SharedConversation, SharedFile, SharedMessage, TimelineContent, TimelineEntry,
};
use serde_json::Value;
use std::collections::HashMap;

const MISSING: &str = "Conversation link expired, revoked or unavailable.";

fn active(db: &Db<'_>, chat: &str) -> Result<crate::chats::Conversation> {
    let conversation = required(db.conversation(chat)?, MISSING)?;
    if conversation.lifecycle != ConversationLifecycle::Active {
        return Err(Error::not_found(MISSING));
    }
    Ok(conversation)
}

pub(crate) fn revoke(db: &Db<'_>, chat: &str) -> Result<()> {
    if let Some(share) = db.kv_as::<ChatShare>(&format!("conversation-share:{chat}"))?
        && let Some(token) = share.token
    {
        db.delete(&format!("conversation-link:{token}"))?;
    }
    db.delete(&format!("conversation-share:{chat}"))
}

pub(crate) async fn manage(
    s: &Service,
    operation: ChatOperationId,
    args: Value,
    context: ResumeContext,
) -> Result<Value> {
    // Sharing is an owner/management capability even when merely reading its URL.
    let authority = Authority::new(s, context, "manage", false).await?;
    let (chat, hours) = if operation == ChatOperationId::SetChatShare {
        let input: SetChatShareInput =
            serde_json::from_value(args).map_err(|error| Error::bad(error.to_string()))?;
        if !(1..=720).contains(&input.expires_in_hours) {
            return Err(Error::bad("Choose an expiration from 1 to 720 hours."));
        }
        (input.chat_id.to_string(), Some(input.expires_in_hours))
    } else {
        let input: ChatInput =
            serde_json::from_value(args).map_err(|error| Error::bad(error.to_string()))?;
        (input.chat_id.to_string(), None)
    };
    let origin = if hours.is_some() {
        crate::artifacts::sharing::public_origin(s).await?
    } else {
        String::new()
    };
    authority.recheck(s).await?;
    s.store
        .transaction(move |db| {
            authority.authorize(db)?;
            active(db, &chat)?;
            let key = format!("conversation-share:{chat}");
            if operation == ChatOperationId::GetChatShare {
                return Ok(serde_json::to_value(
                    db.kv_as::<ChatShare>(&key)?.unwrap_or_default(),
                )?);
            }
            revoke(db, &chat)?;
            let Some(hours) = hours else {
                return Ok(serde_json::to_value(ChatShare::default())?);
            };
            let token = id();
            let expires = now() + i64::from(hours) * 3_600_000;
            let share = ChatShare {
                token: Some(token.clone()),
                public_url: Some(format!("{origin}/conversations/{token}")),
                expires_at: Some(expires),
            };
            db.set(
                &format!("conversation-link:{token}"),
                &Value::String(chat.clone()),
                Some(expires),
            )?;
            db.set_as(&key, &share, Some(expires))?;
            tracing::info!(
                chat_id = chat,
                expires_at = expires,
                "conversation sharing enabled"
            );
            Ok(serde_json::to_value(share)?)
        })
        .await
}

/// The relay's anonymous capability permits only these paths for this token.
pub(crate) fn public_read(path: &str, method: &str, token: &str) -> bool {
    if !matches!(method, "GET" | "HEAD") || uuid(token).is_err() {
        return false;
    }
    matches!(path.split('/').collect::<Vec<_>>().as_slice(),
        ["", "api", "shared-conversations", key] if *key == token)
        || matches!(path.split('/').collect::<Vec<_>>().as_slice(),
        ["", "api", "shared-conversations", key, "artifacts", artifact] if *key == token && uuid(artifact).is_ok())
}

const MESSAGE_BYTES: usize = 64 * 1024;
/// The web page asks for the rest of a longer message when its reader does.
const SHARED_MESSAGE_BYTES: usize = 256 * 1024;

fn message_text(entry: &TimelineEntry) -> Option<(&'static str, &str)> {
    match &entry.content {
        TimelineContent::UserMessage { text, .. } => Some(("User", text)),
        TimelineContent::AgentMessage {
            text, echo: false, ..
        } => Some(("Agent", text)),
        _ => None,
    }
}

/// One displayed section of a message. Archived interface data is projected as in forks
/// before paging, so continuation offsets always refer to the displayed transcript.
fn section(
    entry: &TimelineEntry,
    offset: usize,
    limit: usize,
) -> Result<Option<(&'static str, String, Option<usize>)>> {
    let Some((label, text)) = message_text(entry) else {
        return Ok(None);
    };
    let snapshot;
    let text = if label == "Agent" && text.contains("```cairn-ui") {
        snapshot = transcript_snapshot(text.to_owned());
        snapshot.as_str()
    } else {
        text
    };

    if offset > text.len() || !text.is_char_boundary(offset) {
        return Err(Error::bad("Invalid message offset."));
    }
    let end = text.floor_char_boundary(offset.saturating_add(limit).min(text.len()));
    Ok(Some((
        label,
        text[offset..end].to_owned(),
        (end < text.len()).then_some(end),
    )))
}

/// A message's identifier under one link. Its own carries counters of the installation.
fn shared_id(token: &str, id: &str) -> String {
    crate::auth::digest(&format!("{token}:{id}"))
}

fn created_at(entry: &TimelineEntry) -> i64 {
    match &entry.content {
        TimelineContent::UserMessage { sent_at, .. } => *sent_at,
        _ => entry.created_at,
    }
}

/// The latest time shown on a message before a position. A message queued while the agent
/// worked shows an earlier time than the reply it follows, so this reads back to a reply.
fn latest_before(db: &Db<'_>, run: &str, mut position: i64) -> Result<Option<i64>> {
    let mut latest = None;
    while let Some(entry) = crate::timeline::messages(db, run, position, 1)?.0.pop() {
        position = entry.position;
        let Some((role, _)) = message_text(&entry) else {
            continue;
        };
        latest = latest.max(Some(created_at(&entry)));
        if role == "Agent" {
            break;
        }
    }
    Ok(latest)
}

fn shared_message(
    token: &str,
    entry: &TimelineEntry,
    offset: usize,
) -> Result<Option<SharedMessage>> {
    let Some((_, text, next)) = section(entry, offset, SHARED_MESSAGE_BYTES)? else {
        return Ok(None);
    };
    let (role, answers) = match &entry.content {
        TimelineContent::UserMessage { question_id, .. } => ("user", question_id.is_some()),
        _ => ("agent", false),
    };
    Ok(Some(SharedMessage {
        id: shared_id(token, &entry.id),
        role: role.into(),
        text,
        answers,
        created_at: created_at(entry),
        next_offset: next.map(|next| next as u64),
    }))
}

/// Readers fetch files through the conversation link alone: neither a file's own public
/// link nor its private address leaves the installation. Numbers stand for the keys that
/// group its versions and the files of an answer.
fn shared_files(files: Vec<Deliverable>) -> Vec<SharedFile> {
    let (mut keys, mut answers) = (HashMap::new(), HashMap::new());
    files
        .into_iter()
        .map(|file| {
            let next = keys.len() as u64;
            let series = *keys.entry(file.key).or_insert(next);
            let next = answers.len() as u64;
            let answer = *answers.entry(file.message_id).or_insert(next);
            SharedFile {
                id: file.id,
                file: series,
                answer,
                version: file.version,
                title: file.title,
                name: file.name,
                kind: file.kind,
                media_type: file.media_type,
                size: file.size,
                created_at: file.created_at,
                preview_status: file.preview_status,
                width: file.width,
                height: file.height,
                duration: file.duration,
                excerpt: file.excerpt,
            }
        })
        .collect()
}

fn render_message(html: &mut String, entry: &TimelineEntry, offset: usize) -> Result<()> {
    let Some((label, text, next)) = section(entry, offset, MESSAGE_BYTES)? else {
        return Ok(());
    };
    html.push_str(&format!(
        "<article><strong>{label}</strong><pre>{}</pre>",
        escape(&text)
    ));
    if let Some(next) = next {
        let entry_id: String = url::form_urlencoded::byte_serialize(entry.id.as_bytes()).collect();
        html.push_str(&format!(
            "<a href=\"?message={entry_id}&amp;offset={next}\">Continue message</a>"
        ));
    }
    html.push_str("</article>");
    Ok(())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub(crate) async fn http(
    s: &Service,
    token: &str,
    artifact: Option<&str>,
    request: Request,
) -> Result<Response> {
    if !public_read(request.uri().path(), request.method().as_str(), token) {
        return Err(Error::not_found(MISSING));
    }
    let token = token.to_owned();
    let artifact = artifact.map(str::to_owned);
    let query: HashMap<String, String> =
        serde_urlencoded::from_str(request.uri().query().unwrap_or(""))
            .map_err(|_| Error::bad("Invalid query."))?;
    let before = query
        .get("before")
        .map(|value| value.parse::<i64>())
        .transpose()
        .map_err(|_| Error::bad("Invalid history cursor."))?
        .unwrap_or(i64::MAX);
    let message = query.get("message").cloned();
    let offset = query
        .get("offset")
        .map(|value| value.parse::<usize>())
        .transpose()
        .map_err(|_| Error::bad("Invalid message offset."))?
        .unwrap_or(0);
    // Beacon's page of the web app reads the same content as data; without it, and for
    // readers without scripts, this route stays a self-contained document.
    let data = query.contains_key("data");
    let (content, file) = s.store.read_snapshot(move |db| {
        let chat = required(db.kv_as::<String>(&format!("conversation-link:{token}"))?, MISSING)?;
        let conversation = active(db, &chat)?;
        let share = required(db.kv_as::<ChatShare>(&format!("conversation-share:{chat}"))?, MISSING)?;
        if share.token.as_deref() != Some(&token) { return Err(Error::not_found(MISSING)); }
        let run = conversation.id.as_str();
        if let Some(artifact) = artifact {
            return Ok((String::new(), Some(required(db.artifact(run, &artifact)?, MISSING)?)));
        }
        if data {
            let value = if let Some(message) = message {
                let ids = crate::timeline::message_ids(db, run)?;
                let id = required(ids.into_iter().find(|id| shared_id(&token, id) == message), MISSING)?;
                let entry = required(crate::timeline::entry(db, run, &id)?, MISSING)?;
                serde_json::to_string(&required(shared_message(&token, &entry, offset)?, MISSING)?)?
            } else {
                let (cards, more) = crate::timeline::messages(db, run, before, 100)?;
                let start = cards.first().filter(|_| more).map(|first| first.position);
                serde_json::to_string(&SharedConversation {
                    title: conversation.title,
                    expires_at: share.expires_at.unwrap_or_default(),
                    before: start,
                    previous_at: start.map(|start| latest_before(db, run, start)).transpose()?.flatten(),
                    messages: cards.iter().filter_map(|card| shared_message(&token, card, 0).transpose()).collect::<Result<_>>()?,
                    files: if before == i64::MAX { shared_files(db.artifacts(Some(run))?) } else { Vec::new() },
                })?
            };
            return Ok((value, None));
        }
        let mut html = format!("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex,nofollow,noarchive\"><meta name=\"referrer\" content=\"no-referrer\"><title>{}</title><style>body{{font:16px system-ui;margin:0;background:#f6f7f8;color:#20252b}}main{{max-width:850px;margin:auto;padding:24px}}article,aside{{background:white;border:1px solid #ddd;border-radius:12px;padding:20px;margin:16px 0}}pre{{white-space:pre-wrap;overflow-wrap:anywhere;font:inherit}}a{{color:#276258}}small{{color:#58636e}}li{{margin:12px 0}}</style></head><body><main><small>Cairn · Shared conversation · Read only</small><h1>{}</h1><p>This link expires {} UTC. Messages and published files may update until then.</p>", escape(&conversation.title), escape(&conversation.title), chrono::DateTime::from_timestamp_millis(share.expires_at.unwrap_or_default()).map(|time| time.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default());
        if let Some(message) = message {
            let entry = required(crate::timeline::entry(db, run, &message)?, MISSING)?;
            if message_text(&entry).is_none() { return Err(Error::not_found(MISSING)); }
            html.push_str("<nav><a href=\"?\">Back to conversation</a></nav>");
            render_message(&mut html, &entry, offset)?;
        } else {
            let (cards, more) = crate::timeline::page(db, run, before, 100)?;
            if more && let Some(first) = cards.first() {
                html.push_str(&format!("<a href=\"?before={}\">Earlier messages</a>", first.position));
            }
            for card in cards { render_message(&mut html, &card, 0)?; }
        }
        // Include every published version, regardless of its individual visibility.
        html.push_str("<aside><h2>Published files</h2><ul>");
        for item in db.artifacts(Some(run))? {
            let url = format!("{}/artifacts/{}", share.public_url.as_deref().unwrap_or(""), item.id);
            html.push_str(&format!("<li><a href=\"{}\">{} · v{}</a> <small>{} · {} bytes</small> · <a href=\"{}?download=1\">Download</a></li>", escape(&url), escape(&item.title), item.version, escape(&item.name), item.size, escape(&url)));
        }
        html.push_str("</ul></aside></main></body></html>");
        Ok((html, None))
    }).await?;
    let mut response = if let Some(file) = file {
        let mut response = crate::artifacts::serve(s, &file, request).await?;
        response
            .extensions_mut()
            .remove::<crate::http::Uncompressed>();
        response
    } else {
        let mut response = if data {
            ([(CONTENT_TYPE, "application/json")], content).into_response()
        } else {
            Html(content).into_response()
        };
        if request.method() == "HEAD" {
            *response.body_mut() = Body::empty();
        }
        response
    };
    for (name, value) in [
        ("cache-control", "no-store"),
        ("x-robots-tag", "noindex, nofollow, noarchive"),
        ("referrer-policy", "no-referrer"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    Ok(response)
}

fn literal_end(line: &str) -> Option<&'static str> {
    if line.starts_with("<!--") {
        return Some("-->");
    }
    if line.starts_with("<![CDATA[") {
        return Some("]]>");
    }
    if line.starts_with("<?") {
        return Some("?>");
    }
    let tag = line
        .strip_prefix('<')?
        .split([' ', '\t', '\r', '\n', '>'])
        .next()?;
    ["</pre>", "</code>", "</script>", "</style>", "</textarea>"]
        .into_iter()
        .find(|end| tag.eq_ignore_ascii_case(&end[2..end.len() - 1]))
}

/// Preserve the public and forked transcript of historical messages. Only the
/// summary was ever shared. The serialized data must stay in the original chat.
pub(crate) fn transcript_snapshot(text: String) -> String {
    static LIST_FENCE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^( {0,3}(?:[-+*]|[0-9]{1,9}[.)])[ \t]{1,4})(`{3,}|~{3,})([^\n]*)")
            .unwrap()
    });
    if !text.contains("```cairn-ui") {
        return text;
    }

    let mut result = String::new();
    let mut list_indent = 0;
    let mut literal = None;
    let mut marker: Option<(char, usize)> = None;
    let mut body = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        if list_indent > 0
            && !line.trim().is_empty()
            && line.len() - line.trim_start_matches([' ', '\t']).len() < list_indent
        {
            list_indent = 0;
            marker = None;
        }
        let content = line.get(list_indent..).unwrap_or_default();
        let trimmed = content.trim_start_matches(' ');
        if marker.is_none()
            && let Some(end) = literal.or_else(|| {
                if line.len() - trimmed.len() <= 3 {
                    literal_end(trimmed)
                } else {
                    None
                }
            })
        {
            literal = (!line.to_ascii_lowercase().contains(end)).then_some(end);
            result.push_str(line);
            continue;
        }
        if marker.is_none()
            && let Some(item) = LIST_FENCE.captures(line)
        {
            if !item[2].starts_with('`') || !item[3].contains('`') {
                list_indent = item[1].len();
                marker = Some((item[2].chars().next().unwrap(), item[2].len()));
            }
            result.push_str(line);
            continue;
        }
        if content.len() - trimmed.len() <= 3
            && let Some(ch @ ('`' | '~')) = trimmed.chars().next()
        {
            let tail = trimmed.trim_start_matches(ch);
            let width = trimmed.len() - tail.len();
            match marker {
                Some((open, size)) if open == ch && width >= size && tail.trim().is_empty() => {
                    marker = None;
                    list_indent = 0;
                    if let Some(from) = body.take() {
                        result.push_str(&snapshot_label(&text[from..start]));
                        if line.ends_with('\n') {
                            result.push('\n');
                        }
                        continue;
                    }
                }
                None if width >= 3 && (ch != '`' || !tail.contains('`')) => {
                    marker = Some((ch, width));
                    if line.trim_end_matches([' ', '\t', '\r', '\n']) == "```cairn-ui" {
                        body = Some(offset);
                    }
                }
                _ => {}
            }
        }
        if body.is_none() {
            result.push_str(line);
        }
    }
    if let Some(from) = body {
        result.push_str(&snapshot_label(&text[from..]));
    }
    result
}

fn snapshot_label(source: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Summary {
        summary: String,
    }

    let Some(summary) = (source.len() <= 65536)
        .then(|| serde_json::from_str::<Summary>(source).ok())
        .flatten()
        .map(|doc| doc.summary)
        .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 500)
    else {
        return "Archived content omitted".into();
    };
    // A code fence keeps even media references and HTML in the label inert.
    format!("```text\n{}\n```", summary.replace('`', "′"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn archived_data_stays_private_even_when_the_fence_is_unfinished() {
        let data = json!({"summary":"Forecast", "nodes":[{"value":"private"}]});
        for suffix in ["", "\n```"] {
            let message = format!("Before\n```cairn-ui\n{data}{suffix}");
            assert_eq!(
                transcript_snapshot(message),
                "Before\n```text\nForecast\n```"
            );
        }
    }

    #[test]
    fn transcript_preserves_examples_and_never_activates_summary_markup() {
        let quoted = "````md\n```cairn-ui\n{}\n```\n````";
        let document = json!({ "summary": "Result\n```cairn-ui\n![image](external)" });
        let source = format!("{quoted}\n```cairn-ui\n{document}\n```\nConclusion");
        let projected = transcript_snapshot(source);
        assert!(projected.starts_with(quoted));
        assert!(projected.ends_with("```\nConclusion"));
        assert_eq!(projected.matches("```cairn-ui").count(), 1);
        assert_eq!(transcript_snapshot(projected.clone()), projected);
    }

    #[test]
    fn list_examples_and_inline_code_do_not_swallow_the_next_reply() {
        let prefix = "- ```sh\n  echo 1\n  ```\n\n```inline```\n";
        let result = transcript_snapshot(format!("{prefix}```cairn-ui\n{{}}\n```"));
        assert!(result.starts_with(prefix));
        assert!(!result.contains("cairn-ui"));
    }

    #[test]
    fn raw_examples_stay_inert_in_forks() {
        let quoted =
            "<PRE><code>\n```cairn-ui\n{}\n```\n</code></pre>\n<!--\n```cairn-ui\n{}\n```\n-->\n";
        let result = transcript_snapshot(format!("{quoted}```cairn-ui\n{{}}\n```"));
        assert!(result.starts_with(quoted));
        assert_eq!(result.matches("```cairn-ui").count(), 2);
    }
}
