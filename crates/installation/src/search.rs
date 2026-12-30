//! Search a bounded portion of the current timeline in one read snapshot.
//! No transcript, snippet or query cache survives the request. The cursor is
//! purely a scan position, never a capability to read a conversation.
mod documents;
#[cfg(test)]
mod tests;
mod text;

use crate::{
    error::{Error, Result},
    store::Db,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use cairn_contracts::{
    ConversationId, SearchAnchor, SearchChatsInput, SearchChatsOutput, SearchHit, SearchSource,
};
use documents::Document;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use text::Query;

const PAGE: usize = 32;
const MAX_DOCUMENTS: usize = 2048;
const MAX_TEXT: usize = 4 * 1024 * 1024;
const MAX_CURSOR: usize = 4096;

struct Chat {
    id: String,
    title: String,
    updated_at: i64,
}

/// Within each round visit one chat from each delegation tree before
/// considering another chat from that tree. Use immutable creation order
/// within a round so live replies never reshuffle an existing page.
fn interleave(db: &Db<'_>, chats: &mut [Chat]) -> Result<()> {
    if chats.len() < 2 {
        return Ok(());
    }
    let parents = db.lineages()?;
    let mut counts = HashMap::new();
    let mut rank = HashMap::new();
    for chat in chats.iter() {
        let mut root = &chat.id;
        for _ in 0..parents.len() {
            let Some(parent) = parents.get(root) else {
                break;
            };
            root = &parent.chat_id;
        }
        let count = counts.entry(root.clone()).or_insert(0usize);
        *count += 1;
        rank.insert(chat.id.clone(), *count);
    }
    chats.sort_by_key(|chat| rank[&chat.id]);
    Ok(())
}

fn eligible(
    db: &Db<'_>,
    input: &SearchChatsInput,
    members: Option<&HashSet<String>>,
    ceiling: i64,
) -> Result<Vec<Chat>> {
    let chat = input
        .open
        .as_ref()
        .map(|anchor| &anchor.chat_id)
        .or(input.chat_id.as_ref());
    if let (Some(chat), Some(filter)) = (chat, &input.chat_id)
        && chat != filter
    {
        return Ok(Vec::new());
    }
    let select = "SELECT id,title,updated_at FROM conversations
        WHERE lifecycle='active' AND rowid<=?1
        AND (?2 IS NULL OR project_id=?2) AND (?3 IS NULL OR agent_id=?3)";
    let sql = if chat.is_some() {
        format!("{select} AND id=?4")
    } else {
        format!("{select} ORDER BY created_at DESC,id")
    };
    let mut statement = db.0.prepare_cached(&sql)?;
    let args = [
        input.project_id.map(|id| id.to_string()),
        input.agent_id.map(|id| id.to_string()),
    ];
    let mut rows = if let Some(chat) = chat {
        statement.query(params![ceiling, args[0], args[1], chat.0])?
    } else {
        statement.query(params![ceiling, args[0], args[1]])?
    };
    let mut chats = Vec::new();
    while let Some(row) = rows.next()? {
        let id = row.get::<_, String>(0)?;
        if members.is_none_or(|members| members.contains(&id)) {
            chats.push(Chat {
                id,
                title: row.get(1)?,
                updated_at: row.get(2)?,
            });
        }
    }
    interleave(db, &mut chats)?;
    Ok(chats)
}

impl Document {
    fn hit(
        &self,
        chat: &Chat,
        occurrence: u32,
        range: std::ops::Range<usize>,
        context: usize,
    ) -> SearchHit {
        let (before, matched, after) = text::excerpt(&self.text, range, context);
        SearchHit {
            anchor: SearchAnchor {
                chat_id: ConversationId(chat.id.clone()),
                source: self.source,
                entry_id: self.entry_id.clone(),
                revision: self.revision.clone(),
                occurrence,
            },
            title: chat.title.clone(),
            updated_at: self.updated_at,
            before,
            matched,
            after,
        }
    }
}

fn open(
    db: &Db<'_>,
    chats: &[Chat],
    query: &Query,
    anchor: &SearchAnchor,
    source: Option<SearchSource>,
) -> Result<Option<SearchHit>> {
    let Some(chat) = chats.first() else {
        return Ok(None);
    };
    if source.is_some_and(|s| s != anchor.source)
        || anchor.entry_id.chars().count() > 1024
        || anchor.revision.len() > 100
    {
        return Ok(None);
    }
    let Some(document) = Document::open(db, chat, anchor)? else {
        return Ok(None);
    };
    if document.source != anchor.source
        || document.entry_id != anchor.entry_id
        || document.revision != anchor.revision
    {
        return Ok(None);
    }
    Ok(query
        .matches(&document.text)
        .nth(anchor.occurrence as usize)
        .map(|range| document.hit(chat, anchor.occurrence, range, 3000)))
}

/// Each slot records a chat index, an inclusive event position, and the
/// offset and revision for an unfinished document. Tuple encoding leaves
/// room in the cursor for a full page of active conversations.
type Slot = (usize, i64, Option<(u32, String)>);

/// No source text, account information, conversation IDs or query terms
/// go into the cursor.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    ceiling: i64,
    order: String,
    next: usize,
    pending: VecDeque<Slot>,
}

impl Cursor {
    fn start(db: &Db<'_>, cursor: Option<&str>) -> Result<Self> {
        if let Some(encoded) = cursor {
            let invalid = || Error::bad("Invalid search cursor.");
            if encoded.len() > MAX_CURSOR {
                return Err(invalid());
            }
            let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
            let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            if cursor.pending.len() > PAGE
                || cursor.order.len() != 64
                || cursor.ceiling < 0
                || cursor.pending.iter().any(|(index, position, resume)| {
                    *index >= cursor.next
                        || *position < 0
                        || resume.as_ref().is_some_and(|(_, revision)| {
                            revision.len() > 24 || !revision.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                })
            {
                return Err(invalid());
            }
            return Ok(cursor);
        }
        let ceiling = db.0.query_row(
            "SELECT COALESCE(max(rowid),0) FROM conversations",
            [],
            |row| row.get(0),
        )?;
        Ok(Self {
            ceiling,
            order: String::new(),
            next: 0,
            pending: VecDeque::new(),
        })
    }

    fn bind(&mut self, chats: &[Chat]) -> bool {
        let mut digest = blake3::Hasher::new();
        for chat in chats {
            digest.update(chat.id.as_bytes());
            digest.update(&[0]);
        }
        let order = digest.finalize().to_hex().to_string();
        if self.next > chats.len() || (!self.order.is_empty() && self.order != order) {
            return false;
        }
        self.order = order;
        true
    }

    fn refill(&mut self, chats: &[Chat]) {
        while self.pending.len() < PAGE && self.next < chats.len() {
            self.pending.push_back((self.next, i64::MAX, None));
            self.next += 1;
        }
    }
}

#[derive(Default)]
struct Page {
    hits: Vec<SearchHit>,
    bytes: usize,
    documents: usize,
    stale: bool,
}

impl Page {
    fn full(&self) -> bool {
        self.hits.len() >= PAGE || self.documents >= MAX_DOCUMENTS || self.bytes >= MAX_TEXT
    }

    fn scan(
        &mut self,
        db: &Db<'_>,
        cursor: &mut Cursor,
        chats: &[Chat],
        source: Option<SearchSource>,
        query: &Query,
    ) -> Result<()> {
        // Keep only proposal IDs for conversations still in this page's rotation.
        let mut plans = HashMap::new();
        cursor.refill(chats);
        while !self.full() && !cursor.pending.is_empty() {
            // Reserve room on this page for independent conversations.
            let quota = (PAGE - self.hits.len()).div_ceil(cursor.pending.len());
            let stop = self.hits.len() + quota;
            let (index, mut position, mut resume) = cursor.pending.pop_front().unwrap();
            let chat = &chats[index];
            let finished = documents::batch(
                db,
                chat,
                source,
                position,
                plans.entry(index).or_default(),
                |at, document| {
                    self.documents += 1;
                    let mut offset = 0;
                    if let Some((skip, revision)) = resume.take() {
                        if position != at
                            || document.as_ref().is_none_or(|doc| doc.revision != revision)
                        {
                            self.stale = true;
                            return false;
                        }
                        offset = skip;
                    }

                    if let Some(document) = document {
                        self.bytes += document.text.len();
                        for (n, range) in query
                            .matches(&document.text)
                            .enumerate()
                            .skip(offset as usize)
                        {
                            if self.hits.len() == stop {
                                position = at;
                                resume = Some((n as u32, document.revision.clone()));
                                return false;
                            }
                            self.hits.push(document.hit(chat, n as u32, range, 64));
                        }
                    }
                    position = at - 1;
                    !self.full() && self.hits.len() < stop
                },
            )?;
            if self.stale || (finished && resume.is_some()) {
                self.stale = true;
                return Ok(());
            }
            if finished {
                plans.remove(&index);
            } else {
                cursor.pending.push_back((index, position, resume));
            }
            cursor.refill(chats);
        }
        Ok(())
    }
}

pub(crate) fn search(
    db: &Db<'_>,
    input: SearchChatsInput,
    account: Option<&str>,
) -> Result<SearchChatsOutput> {
    let query = Query::parse(&input.query)?;
    if input.open.is_some() && input.cursor.is_some() {
        return Err(Error::bad("Open an occurrence or request a page."));
    }
    let members = if let Some(group) = &input.group_id {
        let reader = account
            .filter(|a| !a.is_empty())
            .ok_or_else(|| Error::forbidden("A personal group requires an account."))?;
        Some(crate::organizer::members(db, reader, group)?)
    } else {
        None
    };
    let mut cursor = Cursor::start(db, input.cursor.as_deref())?;
    let chats = eligible(db, &input, members.as_ref(), cursor.ceiling)?;
    if let Some(anchor) = input.open {
        let hit = open(db, &chats, &query, &anchor, input.source)?;
        // Message revisions and plan positions share the event sequence.
        // A plan can arrive without a summary update or a new message.
        // Observe both in the same snapshot as the selected passage.
        let latest_revision = if hit.is_some() {
            let mut activity = db.0.prepare_cached(
                "SELECT max(
                    COALESCE((SELECT max(revision) FROM timeline_entries
                              WHERE chat_id=?1 AND kind='agentMessage'
                                AND json_extract(content,'$.echo') IS NOT 1),0),
                    COALESCE((SELECT max(id) FROM events
                              WHERE chat_id=?1 AND type='item.completed'
                                AND json_extract(payload,'$.item.type')='proposed_plan'
                                AND COALESCE(json_extract(payload,'$.item.parent_id'),'')=''
                                AND json_type(payload,'$.item.text')='text'
                                AND json_extract(payload,'$.item.text')!=''),0)
                 )",
            )?;
            let revision: i64 = activity.query_row([anchor.chat_id.0], |row| row.get(0))?;
            Some(revision.to_string())
        } else {
            None
        };
        return Ok(SearchChatsOutput {
            latest_revision,
            stale: hit.is_none(),
            hits: hit.into_iter().collect(),
            next_cursor: None,
        });
    }
    let mut page = Page::default();
    if cursor.bind(&chats) {
        page.scan(db, &mut cursor, &chats, input.source, &query)?;
    } else {
        page.stale = true;
    }
    if page.stale {
        return Ok(SearchChatsOutput {
            hits: Vec::new(),
            next_cursor: None,
            latest_revision: None,
            stale: true,
        });
    }
    let next_cursor = if cursor.pending.is_empty() {
        None
    } else {
        Some(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor)?))
    };
    Ok(SearchChatsOutput {
        hits: page.hits,
        next_cursor,
        latest_revision: None,
        stale: false,
    })
}
