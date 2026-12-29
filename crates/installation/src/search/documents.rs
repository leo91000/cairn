//! Search only sources that are part of a conversation's readable transcript.
//! Reuse timeline hydration for messages so later edits replace streamed drafts.
//! Proposal events have no timeline card. Their partial index holds IDs only.
use super::{Chat, text::readable};
use crate::{
    chats::{ItemId, item_id},
    error::Result,
    store::Db,
    timeline,
};
use cairn_contracts::{SearchAnchor, SearchSource, TimelineContent};
use rusqlite::{OptionalExtension, params};
use std::collections::{HashMap, HashSet};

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
            revision: blake3::hash(chat.title.as_bytes()).to_hex()[..24].to_owned(),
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
                plan(db, &chat.id, id, &mut None)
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

/// The same request can be replayed after an attempt boundary. Within a
/// turn a provider may introduce or omit a request ID on a later update.
/// Track the most recent event for each logical proposal, just as the live
/// reader does. Reading identities alone avoids hydrating superseded bodies.
fn current_plans(db: &Db<'_>, chat: &str) -> Result<HashSet<i64>> {
    let mut statement = db.0.prepare_cached(
        "SELECT id, json_extract(payload,'$.item.id'),
            COALESCE(CAST(json_extract(payload,'$.item.request_id') AS TEXT),''),
            (SELECT max(id) FROM events
             WHERE chat_id=p.chat_id AND id<p.id
               AND (type IN ('turn.started','turn.completed','turn.failed')
                    OR (type='status' AND json_type(payload,'$.attempt')='true')))
         FROM events p WHERE chat_id=? AND type='item.completed'
           AND json_extract(payload,'$.item.type')='proposed_plan'
           AND COALESCE(json_extract(payload,'$.item.parent_id'),'')=''
           AND json_type(payload,'$.item.text')='text'
           AND json_extract(payload,'$.item.text')!=''
         ORDER BY id",
    )?;
    let mut rows = statement.query([chat])?;
    let mut requests = HashMap::new();
    let mut in_turn: HashMap<ItemId, (i64, String)> = HashMap::new();
    let mut turn = None;
    let mut visible = HashSet::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let Some(item) = item_id(row.get_ref(1)?) else {
            // An anonymous proposal cannot supersede another one.
            visible.insert(id);
            continue;
        };
        let mut request: String = row.get(2)?;
        let boundary: Option<i64> = row.get(3)?;
        if boundary != turn {
            in_turn.clear();
            turn = boundary;
        }

        let same_turn = in_turn.get(&item);
        if request.is_empty()
            && let Some((_, previous_request)) = same_turn
        {
            request.clone_from(previous_request);
        }
        let replay = if request.is_empty() {
            None
        } else {
            requests.insert((item.clone(), request.clone()), id)
        };
        let compatible =
            same_turn.filter(|(_, previous)| previous.is_empty() || *previous == request);
        if let Some(previous) = replay.or_else(|| compatible.map(|(event, _)| *event)) {
            visible.remove(&previous);
        }
        in_turn.insert(item, (id, request));
        visible.insert(id);
    }
    Ok(visible)
}

fn plan(
    db: &Db<'_>,
    chat: &str,
    id: i64,
    current: &mut Option<HashSet<i64>>,
) -> Result<Option<Document>> {
    if current.is_none() {
        *current = Some(current_plans(db, chat)?);
    }
    if current
        .as_ref()
        .is_none_or(|visible| !visible.contains(&id))
    {
        return Ok(None);
    }
    Ok(db.0.prepare_cached(
        "SELECT created_at, json_extract(payload,'$.item.text') FROM events WHERE chat_id=? AND id=?",
    )?.query_row(params![chat, id], |row| {
        let text: String = row.get(1)?;
        Ok(Document {
            source: SearchSource::Plan,
            entry_id: format!("plan:{id}"),
            revision: id.to_string(),
            updated_at: row.get(0)?,
            text: readable(&text, true),
        })
    }).optional()?)
}

/// Return up to one batch of identifiers, loading bodies only as needed.
/// A user or reply card and a proposal cannot be born at the same event.
pub(super) fn batch(
    db: &Db<'_>,
    chat: &Chat,
    source: Option<SearchSource>,
    position: i64,
    plans: &mut Option<HashSet<i64>>,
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
            None => plan(db, &chat.id, position, plans)?,
        };
        if !visit(position, document) {
            break;
        }
    }
    Ok(false)
}
