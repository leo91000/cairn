//! Search only sources that are part of a conversation's readable transcript.
//! Reuse timeline hydration for messages so later edits replace streamed drafts.
//! Proposal events have no timeline card. Their partial index holds IDs only.
use super::{Chat, text::readable};
use crate::{error::Result, store::Db, timeline};
use cairn_contracts::{SearchAnchor, SearchSource, TimelineContent};
use rusqlite::{OptionalExtension, params};

pub(super) struct Document {
    pub source: SearchSource,
    pub entry_id: String,
    pub revision: String,
    pub updated_at: i64,
    pub text: String,
}

impl Document {
    pub fn title(chat: &Chat) -> Self {
        Self {
            source: SearchSource::Title,
            entry_id: "title".into(),
            revision: blake3::hash(chat.title.as_bytes()).to_hex().to_string(),
            updated_at: chat.updated_at,
            text: readable(&chat.title, false),
        }
    }

    pub fn open(db: &Db<'_>, chat: &Chat, anchor: &SearchAnchor) -> Result<Option<Self>> {
        match anchor.source {
            SearchSource::Title => Ok(Some(Self::title(chat))),
            SearchSource::Agent | SearchSource::User => message(db, &chat.id, &anchor.entry_id),
            SearchSource::Plan => {
                let Some(id) = anchor
                    .entry_id
                    .strip_prefix("plan:")
                    .and_then(|id| id.parse().ok())
                else {
                    return Ok(None);
                };
                plan(db, &chat.id, id)
            }
        }
    }
}

fn message(db: &Db<'_>, chat: &str, id: &str) -> Result<Option<Document>> {
    let Some(entry) = timeline::entry(db, chat, id)? else {
        return Ok(None);
    };
    let (source, text) = match entry.content {
        TimelineContent::AgentMessage { echo: true, .. } => return Ok(None),
        TimelineContent::AgentMessage { text, .. } => (SearchSource::Agent, readable(&text, true)),
        TimelineContent::UserMessage {
            text, message_id, ..
        } => {
            // Never count even the redacted placeholder. Older history (e.g.
            // forks) can outlive a delivery row, so guard both representations.
            if text == "Answered a private question." {
                return Ok(None);
            }
            if let Some(message) = message_id
                && db
                    .0
                    .prepare_cached(
                        "SELECT 1 FROM question_answer_deliveries WHERE message_id=? AND private=1",
                    )?
                    .exists([message])?
            {
                return Ok(None);
            }
            (SearchSource::User, readable(&text, false))
        }
        TimelineContent::Notice { .. } => return Ok(None),
    };
    Ok(Some(Document {
        source,
        entry_id: entry.id,
        revision: entry.revision.to_string(),
        updated_at: entry.updated_at,
        text,
    }))
}

// Match the transcript's proposal supersession rule. Item IDs may recur
// across turn/attempt boundaries. An anonymous plan has no successor key.
fn plan(db: &Db<'_>, chat: &str, id: i64) -> Result<Option<Document>> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT created_at, json_extract(payload,'$.item.text')
         FROM events p
         WHERE chat_id=?1 AND id=?2 AND type='item.completed'
           AND json_extract(payload,'$.item.type')='proposed_plan'
           AND COALESCE(json_extract(payload,'$.item.parent_id'),'')=''
           AND json_type(payload,'$.item.text')='text'
           AND NOT EXISTS (
             SELECT 1 FROM events n
             WHERE n.chat_id=p.chat_id AND n.id>p.id
               AND n.type='item.completed'
               AND json_extract(n.payload,'$.item.type')='proposed_plan'
               AND COALESCE(json_extract(n.payload,'$.item.parent_id'),'')=''
               AND n.id<COALESCE((
                 SELECT min(id) FROM events WHERE chat_id=p.chat_id AND id>p.id AND
                    (type IN ('turn.started','turn.completed','turn.failed')
                     OR (type='status' AND json_type(payload,'$.attempt')='true'))
               ),9223372036854775807)
               AND json_extract(n.payload,'$.item.id')=json_extract(p.payload,'$.item.id')
           )",
        )?
        .query_row(params![chat, id], |row| {
            let text: String = row.get(1)?;
            Ok(Document {
                source: SearchSource::Plan,
                entry_id: format!("plan:{id}"),
                revision: id.to_string(),
                updated_at: row.get(0)?,
                text: readable(&text, true),
            })
        })
        .optional()?)
}

/// Return up to one batch of identifiers, loading bodies only as needed.
/// A user or reply card and a proposal cannot be born at the same event.
pub(super) fn batch(
    db: &Db<'_>,
    chat: &Chat,
    source: Option<SearchSource>,
    position: i64,
    mut visit: impl FnMut(i64, Option<Document>) -> bool,
) -> Result<bool> {
    if position == i64::MAX
        && source.is_none_or(|s| s == SearchSource::Title)
        && !visit(i64::MAX, Some(Document::title(chat)))
    {
        return Ok(false);
    }
    if source == Some(SearchSource::Title) {
        return Ok(true);
    }

    let mut statement = db.0.prepare_cached(
        "SELECT position,id FROM timeline_entries
         WHERE chat_id=?1 AND position<=?2 AND
            ((?3 AND kind='userMessage') OR (?4 AND kind='agentMessage'))
         UNION ALL
         SELECT id,NULL FROM events
         WHERE chat_id=?1 AND id<=?2 AND ?5 AND type='item.completed'
           AND json_extract(payload,'$.item.type')='proposed_plan'
           AND COALESCE(json_extract(payload,'$.item.parent_id'),'')=''
         ORDER BY 1 DESC LIMIT 64",
    )?;
    let mut rows = statement.query(params![
        chat.id,
        position,
        source.is_none_or(|s| s == SearchSource::User),
        source.is_none_or(|s| s == SearchSource::Agent),
        source.is_none_or(|s| s == SearchSource::Plan),
    ])?;
    for _ in 0..64 {
        let Some(row) = rows.next()? else {
            return Ok(true);
        };
        let position = row.get(0)?;
        let document = match row.get::<_, Option<String>>(1)? {
            Some(id) => message(db, &chat.id, &id)?,
            None => plan(db, &chat.id, position)?,
        };
        if !visit(position, document) {
            break;
        }
    }
    Ok(false)
}
