//! Durable replay and live delivery share one cursor. Notifications are hints;
//! SQLite is authoritative, so a slow subscriber never buffers or blocks writes.
use crate::{
    error::{Error, Result},
    http::Input,
    service::Service,
    store::Db,
    validation::{text, uuid},
};
use axum::response::{
    IntoResponse, Response,
    sse::{Event, KeepAlive, Sse},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

const PAGE_EVENTS: i64 = 100;
const PAGE_BYTES: usize = 256 * 1024;
const MAX_HISTORY_VERSION: usize = 200;
/// An opened activity event past this size is read whole with event-content.
const ACTIVITY_EVENT_BYTES: usize = 64 * 1024;
/// At most this many batches of a window are read ahead of opening it.
const OPENING_BATCHES: usize = 16;
/// Every commit wakes every stream. The list stream rebuilds the conversation list at
/// most this often, so an agent writing output does not rebuild it per event.
const LIST_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone)]
struct Scope {
    id: String,
    /// The subscriber's Cairn account, whose read marks the conversation list carries.
    account: String,
    /// A conversation's stream also carries the list, so a browser tab reading a
    /// conversation keeps a single stream within its account's stream capacity.
    with_list: bool,
    defer_list: bool,
}

impl Scope {
    fn new(id: &str, account: &str) -> Self {
        Self {
            id: id.to_owned(),
            account: account.to_owned(),
            with_list: false,
            defer_list: false,
        }
    }

    fn single_chat(&self) -> bool {
        !self.id.is_empty()
    }

    /// The conversation list stream.
    fn list(&self) -> bool {
        self.id.is_empty()
    }

    fn carries_list(&self) -> bool {
        self.list() || (self.with_list && !self.defer_list)
    }
}

struct CachedList {
    revision: u64,
    built_at: Instant,
    chats: Arc<Vec<Value>>,
}

struct ListMetrics {
    since: Instant,
    rebuilds: u64,
    cache_hits: u64,
    coalesced: u64,
    rebuild_us: u64,
    max_rebuild_us: u64,
    pages: u64,
    queue_us: u64,
    read_us: u64,
    max_queue_us: u64,
    max_read_us: u64,
}

impl Default for ListMetrics {
    fn default() -> Self {
        Self {
            since: Instant::now(),
            rebuilds: 0,
            cache_hits: 0,
            coalesced: 0,
            rebuild_us: 0,
            max_rebuild_us: 0,
            pages: 0,
            queue_us: 0,
            read_us: 0,
            max_queue_us: 0,
            max_read_us: 0,
        }
    }
}

impl ListMetrics {
    fn report(&mut self) {
        let elapsed = self.since.elapsed();
        if elapsed < Duration::from_secs(30) {
            return;
        }
        tracing::info!(target: "cairn_performance", operation = "conversation_reads",
            interval_ms = elapsed.as_millis() as u64, pages = self.pages,
            list_rebuilds = self.rebuilds, list_cache_hits = self.cache_hits,
            list_coalesced = self.coalesced, list_build_us = self.rebuild_us,
            max_list_build_us = self.max_rebuild_us, queue_us = self.queue_us,
            read_us = self.read_us, max_queue_us = self.max_queue_us,
            max_read_us = self.max_read_us);
        *self = Self::default();
    }
}

/// Account-scoped lists are shared across tabs. The async gate is taken before
/// enqueueing a SQLite job: concurrent rebuilds never occupy all reader actors
/// waiting on one synchronous lock. Chat events still bypass list pacing.
#[derive(Default)]
pub struct ConversationLists {
    cache: std::sync::Mutex<HashMap<String, CachedList>>,
    gates: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    metrics: std::sync::Mutex<ListMetrics>,
}

impl ConversationLists {
    fn invalidate(&self, account: &str) {
        self.cache.lock().unwrap().remove(account);
    }

    fn gate(&self, account: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.gates
            .lock()
            .unwrap()
            .entry(account.to_owned())
            .or_default()
            .clone()
    }

    /// A newer revision may reuse the list for a quarter second, independently
    /// of chat-event delivery. Its deadline schedules a refresh even if no more
    /// writes arrive. Same-revision lists need no periodic rebuild.
    fn get(
        &self,
        db: &Db<'_>,
        scope: &Scope,
        revision: u64,
    ) -> Result<(Arc<Vec<Value>>, Option<Instant>)> {
        self.get_with_clock(db, scope, revision, Instant::now)
    }

    fn get_with_clock(
        &self,
        db: &Db<'_>,
        scope: &Scope,
        revision: u64,
        clock: impl Fn() -> Instant,
    ) -> Result<(Arc<Vec<Value>>, Option<Instant>)> {
        if let Some(cached) = self.cache.lock().unwrap().get(&scope.account) {
            let refresh_at = cached.built_at + LIST_INTERVAL;
            let same_revision = cached.revision == revision;
            if same_revision || clock() < refresh_at {
                let mut metrics = self.metrics.lock().unwrap();
                metrics.cache_hits += 1;
                metrics.coalesced += u64::from(!same_revision);
                return Ok((cached.chats.clone(), (!same_revision).then_some(refresh_at)));
            }
        }
        let started = Instant::now();
        let chats = Arc::new(conversations(db, scope)?);
        let micros = started.elapsed().as_micros() as u64;
        self.cache.lock().unwrap().insert(
            scope.account.clone(),
            CachedList {
                revision,
                built_at: clock(),
                chats: chats.clone(),
            },
        );
        let mut metrics = self.metrics.lock().unwrap();
        metrics.rebuilds += 1;
        metrics.rebuild_us += micros;
        metrics.max_rebuild_us = metrics.max_rebuild_us.max(micros);
        Ok((chats, None))
    }

    fn record_page(&self, queue: Duration, read: Duration) {
        let mut metrics = self.metrics.lock().unwrap();
        let queue = queue.as_micros() as u64;
        let read = read.as_micros() as u64;
        metrics.pages += 1;
        metrics.queue_us += queue;
        metrics.read_us += read;
        metrics.max_queue_us = metrics.max_queue_us.max(queue);
        metrics.max_read_us = metrics.max_read_us.max(read);
        metrics.report();
    }
}

/// Metadata sent alongside events whenever it changes.
#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    plan_turns_enabled: bool,
    execution: Value,
    chat: Value,
    artifacts: Vec<Value>,
    /// With listPages=1 a conversation arrives before its subscription's list.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    list_pending: bool,
    /// The active requester's agent while the subscriber is waiting for its list.
    #[serde(skip_serializing_if = "Option::is_none")]
    requester_agent_id: Option<String>,
    /// Number of rows sent as list-page events immediately before this batch.
    #[serde(skip_serializing_if = "Option::is_none")]
    list_count: Option<usize>,
    /// The revision of saved history, which deletion leaves unchanged.
    history_revision: Value,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_chats"
    )]
    chats: Option<Arc<Vec<Value>>>,
}

fn serialize_chats<S: serde::Serializer>(
    chats: &Option<Arc<Vec<Value>>>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    chats.as_deref().serialize(serializer)
}

struct Page {
    state: State,
    events: Vec<crate::store::Event>,
    /// An opening window folds runs of finished calls; live pages never do.
    fold: bool,
    /// Timeline cards: the window's snapshot, or the cards its events changed.
    entries: Vec<TimelineEntry>,
    cards: Option<CardRange>,
    draining_cards: bool,
    reset: bool,
    more: bool,
    history: String,
    oldest: Option<i64>,
    has_older: bool,
    list_refresh_at: Option<Instant>,
}

#[derive(Clone)]
struct CardRange {
    run: String,
    from: i64,
    upto: i64,
    window: bool,
    earlier: bool,
    active_wait_pending: bool,
    position: i64,
    id: String,
}

impl CardRange {
    fn read(&mut self, db: &Db<'_>) -> Result<(Vec<TimelineEntry>, bool)> {
        if std::mem::take(&mut self.active_wait_pending)
            && let Some(card) = crate::timeline::active_wait(db, &self.run)?
            && card.position < self.from
            && card.revision < self.from
            && card.revision <= self.upto
        {
            // The normal window does not include an unchanged, older wait.
            return Ok((vec![card], true));
        }
        loop {
            let (entries, more) = if self.window {
                crate::timeline::window_chunk(
                    db,
                    &self.run,
                    self.from,
                    self.upto,
                    self.position,
                    &self.id,
                    self.earlier,
                )?
            } else {
                crate::timeline::changed_chunk(
                    db,
                    &self.run,
                    self.from,
                    self.upto,
                    self.position,
                    &self.id,
                )?
            };
            if let Some(last) = entries.last() {
                self.position = if self.window && !self.earlier {
                    last.position
                } else {
                    last.revision
                };
                self.id.clone_from(&last.id);
            }
            if self.window && self.earlier && !more {
                self.earlier = false;
                self.position = 0;
                self.id.clear();
                if entries.is_empty() {
                    continue;
                }
                return Ok((entries, true));
            }
            return Ok((entries, more));
        }
    }
}

/// Changes to the conversation list since the previous batch of a compact stream.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatChanges {
    /// New conversations and conversations whose summary changed, in full.
    upserts: Vec<Value>,
    /// Conversations that left the list.
    removed: Vec<String>,
    /// Every listed id in order, when the order differs from the previous list
    /// without its removed conversations.
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<Vec<String>>,
}

impl ChatChanges {
    fn between(before: &[Value], after: &[Value]) -> Option<Self> {
        let previous: HashMap<&str, &Value> =
            before.iter().map(|chat| (text(chat, "id"), chat)).collect();
        let listed: std::collections::HashSet<&str> =
            after.iter().map(|chat| text(chat, "id")).collect();

        let upserts: Vec<Value> = after
            .iter()
            .filter(|chat| previous.get(text(chat, "id")) != Some(chat))
            .cloned()
            .collect();
        let removed: Vec<String> = before
            .iter()
            .map(|chat| text(chat, "id"))
            .filter(|id| !listed.contains(id))
            .map(str::to_owned)
            .collect();

        let kept = before
            .iter()
            .map(|chat| text(chat, "id"))
            .filter(|id| listed.contains(id));
        let reordered = !kept.eq(after.iter().map(|chat| text(chat, "id")));
        let order = reordered.then(|| {
            after
                .iter()
                .map(|chat| text(chat, "id").to_owned())
                .collect()
        });

        (!upserts.is_empty() || !removed.is_empty() || order.is_some()).then_some(Self {
            upserts,
            removed,
            order,
        })
    }
}

/// One SSE `batch` event.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Batch {
    events: Vec<crate::store::Event>,
    entries: Vec<TimelineChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    large_entries: Vec<LargeTimelineReference>,
    reset: bool,
    more: bool,
    history: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    oldest: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_older: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<State>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_changes: Option<ChatChanges>,
}

use cairn_contracts::{
    HistoryPage, LargeTimelineReference, TimelineChange, TimelineContent, TimelineEntry,
    TimelineState,
};

#[cfg(test)]
mod read_tests;
pub mod wire;

struct Request {
    after: i64,
    expected: Option<String>,
    window: bool,
    /// The viewer follows the latest output, so a long backlog may become the recent window.
    recent: bool,
    /// The connection's first page: a reader resuming from its saved cursor.
    resume: bool,
}

/// Oldest and newest retained event IDs of a conversation, 0 when it has none.
pub(crate) fn event_bounds(db: &Db<'_>, chat: &str) -> Result<(i64, i64)> {
    Ok(db.0.query_row(
        "SELECT COALESCE((SELECT id FROM events WHERE chat_id=?1 ORDER BY id LIMIT 1),0),
                COALESCE((SELECT id FROM events WHERE chat_id=?1 ORDER BY id DESC LIMIT 1),0)",
        [chat],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

pub(crate) fn history_token(db: &Db<'_>, chat: &str, first: i64) -> Result<String> {
    // Wait-result events are reprojected under current source authorization.
    // A cached cursor must not skip the same event after its projection changes.
    let version = format!("v2:{chat}:{first}");
    // Starting the first execution clears both clients' pre-execution caches.
    // A reconnect across that boundary must receive the entire window again.
    if first > 0 && !db.has_run(chat)? {
        return Ok(format!("{version}:idle"));
    }
    let Some(revision) = db.kv_as::<String>("wait-history-authority-revision")? else {
        return Ok(version);
    };
    let protected = db.0.prepare_cached(
        "SELECT 1 FROM events WHERE chat_id=? AND type IN ('chat.wait','chat.wait_ready','chat.wakeup') LIMIT 1"
    )?.exists([chat])?;
    if protected {
        Ok(format!("{version}:{revision}"))
    } else {
        Ok(version)
    }
}

fn artifacts(db: &Db<'_>, chat: &str) -> Result<Vec<Value>> {
    if chat.is_empty() {
        return Ok(Vec::new());
    }
    db.artifacts(Some(chat))?
        .into_iter()
        .map(|item| Ok(serde_json::to_value(item)?))
        .collect()
}

fn read_page(
    db: &Db<'_>,
    scope: &Scope,
    request: Request,
    lists: &ConversationLists,
    revision: u64,
    list_permit: Option<tokio::sync::OwnedMutexGuard<()>>,
) -> Result<Page> {
    let Request {
        after,
        expected,
        window,
        recent,
        resume,
    } = request;
    let (chats, list_refresh_at) = if scope.carries_list() {
        let (chats, refresh_at) = lists.get(db, scope, revision)?;
        (Some(chats), refresh_at)
    } else {
        (None, None)
    };
    // Only list construction is shared. A slow message, execution or event read in
    // this conversation must not hold up another tab's durable event delivery.
    drop(list_permit);
    let mut chat = if scope.single_chat() {
        let mut chat = crate::chats::public_stream_detail(db, &scope.id, window)?;
        crate::reads::detail_reminder(db, &scope.account, &mut chat)?;
        chat
    } else {
        Value::Null
    };
    let execution = chat["execution"].clone();
    let chat_id = if scope.single_chat() && crate::conversation_lifecycle::is_active(&chat) {
        scope.id.as_str()
    } else {
        ""
    };
    let (first, max) = event_bounds(db, chat_id)?;
    // Events are append-only and IDs are AUTOINCREMENT. The retained first
    // ID changes on pruning.
    // v2 histories carry timeline cards: a v1 reader resets to receive them.
    let history = history_token(db, chat_id, first)?;
    let mut reset = after > max
        || (after > 0 && after < first)
        || expected.as_ref().is_some_and(|value| *value != history);
    // Stop reading rows at the byte budget, rather than allocating an
    // entire page of large historical outputs for every subscriber.
    let start = if reset { 0 } else { after };
    let mut tail = window && (after == 0 || reset);
    // A window's boundary is the oldest row it read, below any subagent steps it skipped.
    let (mut events, mut has_older, mut boundary) = if tail {
        let window = db.live_window(chat_id)?;
        (window.events, window.more, Some(window.oldest))
    } else {
        (
            db.ui_event_batch(chat_id, start, PAGE_EVENTS, PAGE_BYTES)?,
            false,
            None,
        )
    };

    // A backlog longer than one page is mostly text snapshots that later snapshots
    // replaced. When the newest window reaches back to the cursor, it is the whole
    // catch-up: the reader keeps its history and only receives what it lacks.
    let long_backlog = !tail && events.last().is_some_and(|event| event.id < max);
    if window && resume && long_backlog {
        let missing = db.live_events_between(chat_id, start, i64::MAX)?;
        if !missing.more {
            events = missing.events;
        } else if recent {
            // A viewer at the latest output skips the rest: it reopens on the recent
            // window, and older messages load from the window's boundary.
            let window = db.live_window(chat_id)?;
            (events, has_older, boundary) = (window.events, window.more, Some(window.oldest));
            reset = true;
            tail = true;
        }
    }
    let oldest = tail.then(|| {
        events
            .first()
            .map_or(0, |e| boundary.unwrap_or(e.id).min(e.id))
    });
    let cursor = events.last().map_or(start, |e| e.id);
    // A window carries a snapshot of its cards; a continuation carries the cards its
    // events changed. The change cursor is the same event sequence as the stream's.
    let mut range = CardRange {
        run: chat_id.to_owned(),
        from: if tail && has_older {
            oldest.unwrap_or(0)
        } else if tail {
            0
        } else {
            start
        },
        upto: cursor,
        window: tail,
        earlier: tail,
        active_wait_pending: tail,
        position: 0,
        id: String::new(),
    };
    let (entries, more_cards) = range.read(db)?;
    let separate_cards = more_cards
        || (!entries.is_empty()
            && crate::validation::encoded_size(&entries)?
                + crate::validation::encoded_size(&events)?
                > PAGE_BYTES);
    // The stream carries the conversation's execution in its own field.
    if let Some(chat) = chat.as_object_mut() {
        chat.remove("execution");
    }
    // Delegated conversations can also be directed through their requester.
    // Resolve it in the same read as the detail, without waiting for the list.
    let requester_agent_id = if scope.defer_list
        && let Some(id) = chat["requester"]["chatId"].as_str()
    {
        db.conversation(id)?.map(|requester| requester.agent_id)
    } else {
        None
    };
    let state = State {
        list_pending: false,
        requester_agent_id,
        list_count: None,
        plan_turns_enabled: crate::chat_plan_settings::view(db)?.enabled,
        artifacts: artifacts(db, chat_id)?,
        execution,
        chat,
        history_revision: db
            .kv("conversation-history-revision")?
            .unwrap_or_else(|| "initial".into()),
        chats,
    };
    Ok(Page {
        state,
        events,
        fold: tail,
        entries,
        cards: more_cards.then_some(range),
        draining_cards: separate_cards,
        reset,
        more: cursor < max,
        history,
        oldest,
        has_older,
        list_refresh_at,
    })
}

fn conversations(db: &Db<'_>, scope: &Scope) -> Result<Vec<Value>> {
    let mut chats = crate::chats::list(db)?;
    crate::reads::Reads::load(db, &scope.account)?.chats(db, &mut chats)?;
    Ok(chats)
}

async fn page(s: &Service, scope: Scope, request: Request) -> Result<Page> {
    let started = Instant::now();
    let lists = s.conversation_lists.clone();
    let gate = scope.carries_list().then(|| lists.gate(&scope.account));
    let permit = match gate {
        Some(gate) => Some(gate.lock_owned().await),
        None => None,
    };
    // Read before the snapshot starts, so the snapshot includes this revision.
    let revision = s.store.revision();
    s.store
        .read(move |db| {
            let queue = started.elapsed();
            let read = Instant::now();
            // A single SQLite snapshot covers metadata and the event boundary.
            let tx = rusqlite::Transaction::new_unchecked(
                db.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let result = read_page(&Db(&tx), &scope, request, &lists, revision, permit);
            lists.record_page(queue, read.elapsed());
            result
        })
        .await
}

fn cursor(input: &Input) -> Result<i64> {
    let Some(value) = input.headers.get("last-event-id") else {
        return input.number("after", 0, 0, i64::MAX);
    };
    value
        .to_str()
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v >= 0)
        .ok_or_else(|| Error::bad("Invalid event cursor."))
}

pub async fn http(s: Arc<Service>, id: &str, input: Input) -> Result<Response> {
    if input.method != "GET" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    if !id.is_empty() {
        uuid(id)?;
    }
    let after = cursor(&input)?;
    let account = crate::reads::account(&input)?;
    crate::reads::begin(&s, account).await?;
    let scope = Scope {
        with_list: input.query.get("list").is_some_and(|v| v == "1"),
        ..Scope::new(id, account)
    };
    // Subscribe before reading: commits during replay remain observable.
    let changes = s.store.subscribe();
    let expected = input.query.get("history").cloned();
    if expected
        .as_ref()
        .is_some_and(|v| v.len() > MAX_HISTORY_VERSION)
    {
        return Err(Error::bad("Invalid history version."));
    }
    let window = input.query.get("window").is_some_and(|v| v == "1");
    let recent = window && input.query.get("recent").is_some_and(|v| v == "1");
    let request = Request {
        after,
        expected,
        window,
        recent,
        resume: true,
    };
    let paged = input.query.get("listPages").is_some_and(|v| v == "1");
    let mut opening = scope.clone();
    opening.defer_list = paged && scope.with_list && scope.single_chat();
    let first = page(&s, opening, request).await?;
    let subscription = Subscription {
        s,
        scope,
        paged,
        window,
        changes,
        cursor: after,
        pending: Some(first),
        previous: None,
        list: None,
        history: None,
        replies: Replies::default(),
        read_at: Instant::now(),
        list_refresh_at: None,
    };
    let stream = futures_util::stream::try_unfold(
        (subscription, ListPages::default()),
        move |(mut subscription, mut pages)| async move {
            if let Some(event) = pages.next()? {
                return Ok::<_, Error>(Some((event, (subscription, pages))));
            }
            let Some(mut batch) = subscription.next().await? else {
                return Ok(None);
            };
            if paged {
                pages.take_list(&mut batch)?;
            }
            pages.commit = Some(Commit::new(batch, subscription.cursor, paged)?);
            Ok(pages.next()?.map(|event| (event, (subscription, pages))))
        },
    );
    Ok((
        [("x-accel-buffering", "no")],
        Sse::new(stream).keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(10))
                .event(Event::default().event("ping").data("{}")),
        ),
    )
        .into_response())
}

// Keep a single list snapshot across the stream's credit-controlled frames.
// Only the final batch carries a cursor. An interrupted page sequence can be
// discarded without applying removals or advancing the reader's history.
const LIST_PAGE_ROWS: usize = 256;
// Leave room in the direct reader's 8 MB frame for the rest of the batch.
const LIST_PAGE_BYTES: usize = 4 * 1024 * 1024;

fn requires_list_pages(count: usize, payload: &impl Serialize) -> Result<bool> {
    Ok(count > LIST_PAGE_ROWS || crate::validation::encoded_size(payload)? > LIST_PAGE_BYTES)
}

fn list_page_end(rows: &[Value], start: usize) -> Result<usize> {
    let mut bytes = 2; // JSON array brackets
    let mut end = start;
    for row in rows[start..].iter().take(LIST_PAGE_ROWS) {
        bytes += crate::validation::encoded_size(row)? + usize::from(end > start);
        if bytes > LIST_PAGE_BYTES {
            break;
        }
        end += 1;
    }
    Ok(end)
}

type ListUpdate = (Option<Arc<Vec<Value>>>, Option<ChatChanges>);

// Grouped waits can contain many large observations. Both list rows and
// the enclosing batch (which also carries the active chat) need a bound.
struct SplitJson {
    json: String,
    offset: usize,
    index: usize,
}

impl SplitJson {
    fn new(json: String) -> Self {
        Self {
            json,
            offset: 0,
            index: 0,
        }
    }

    fn next_part(&mut self, kind: &str) -> Result<Event> {
        // Compact JSON contains no raw control characters. Embedding it as
        // a JSON string can at most double the bytes (quotes, backslashes).
        const PART_BYTES: usize = (LIST_PAGE_BYTES - 128) / 2;
        let end = self.json.floor_char_boundary(self.offset + PART_BYTES);
        let event = Event::default()
            .event(kind)
            .json_data(serde_json::json!({
                "index": self.index,
                "data": &self.json[self.offset..end],
                "last": end == self.json.len(),
            }))
            .map_err(Error::internal)?;
        self.offset = end;
        self.index += 1;
        Ok(event)
    }
}

enum Commit {
    Inline(Event),
    Split(SplitJson, i64),
}

impl Commit {
    fn new(batch: impl Serialize, cursor: i64, paged: bool) -> Result<Self> {
        if paged {
            // Serialize once to include detail, changes and inline lists in
            // the same budget. A large detail can exceed it even on its own.
            let json = serde_json::to_string(&batch).map_err(Error::internal)?;
            if json.len() > LIST_PAGE_BYTES {
                return Ok(Self::Split(SplitJson::new(json), cursor));
            }
            return Ok(Self::Inline(
                Event::default()
                    .event("batch")
                    .id(cursor.to_string())
                    .data(json),
            ));
        }

        let event = Event::default()
            .event("batch")
            .id(cursor.to_string())
            .json_data(batch)
            .map_err(Error::internal)?;
        Ok(Self::Inline(event))
    }
}

#[derive(Default)]
struct ListPages {
    split: Option<SplitJson>,
    rows: Option<Arc<Vec<Value>>>,
    offset: usize,
    commit: Option<Commit>,
}

impl ListPages {
    fn take_list(&mut self, batch: &mut Batch) -> Result<()> {
        if let Some(state) = &mut batch.state
            && let Some(chats) = &state.chats
            && requires_list_pages(chats.len(), chats.as_ref())?
        {
            state.list_count = Some(chats.len());
            self.rows = state.chats.take();
            self.offset = 0;
        }
        Ok(())
    }

    fn next(&mut self) -> Result<Option<Event>> {
        let Some(rows) = &self.rows else {
            return match self.commit.take() {
                None => Ok(None),
                Some(Commit::Inline(event)) => Ok(Some(event)),
                Some(Commit::Split(mut split, cursor)) => {
                    let event = split.next_part("batch")?;
                    if split.offset == split.json.len() {
                        return Ok(Some(event.id(cursor.to_string())));
                    }
                    self.commit = Some(Commit::Split(split, cursor));
                    Ok(Some(event))
                }
            };
        };

        let mut split = if let Some(split) = self.split.take() {
            split
        } else {
            let end = list_page_end(rows, self.offset)?;
            if end > self.offset {
                let event = Event::default()
                    .event("list-page")
                    .json_data(&rows[self.offset..end])
                    .map_err(Error::internal)?;
                self.offset = end;
                if end == rows.len() {
                    self.rows = None;
                }
                return Ok(Some(event));
            }

            SplitJson::new(serde_json::to_string(&rows[self.offset]).map_err(Error::internal)?)
        };

        let event = split.next_part("list-page")?;
        if split.offset < split.json.len() {
            self.split = Some(split);
        } else {
            self.offset += 1;
            if self.offset == rows.len() {
                self.rows = None;
            }
        }
        Ok(Some(event))
    }
}

struct Subscription {
    s: Arc<Service>,
    scope: Scope,
    paged: bool,
    window: bool,
    changes: tokio::sync::watch::Receiver<u64>,
    cursor: i64,
    pending: Option<Page>,
    previous: Option<State>,
    /// The list a compact stream last sent, which its next changes apply to.
    list: Option<Arc<Vec<Value>>>,
    history: Option<String>,
    replies: Replies,
    /// When the last page was read, to pace rebuilding the conversation list.
    read_at: Instant,
    list_refresh_at: Option<Instant>,
}

impl Subscription {
    async fn read(&mut self, after: i64, expected: Option<String>) -> Result<Page> {
        self.read_at = Instant::now();
        let request = Request {
            after,
            expected,
            window: self.window,
            recent: false,
            resume: false,
        };
        page(&self.s, self.scope.clone(), request).await
    }

    async fn next(&mut self) -> Result<Option<Batch>> {
        loop {
            if self.s.shutdown.is_cancelled() {
                return Ok(None);
            }
            if self.scope.list() && self.pending.is_none() {
                tokio::select! {
                    () = self.s.shutdown.cancelled() => return Ok(None),
                    () = tokio::time::sleep_until((self.read_at + LIST_INTERVAL).into()) => {},
                }
            }
            // Mark observed changes before reading the next durable page.
            if self.pending.is_none() {
                self.changes.borrow_and_update();
            }
            let opening = self.pending.is_some();
            if let Some((mut batch, has_backlog)) = self.poll().await? {
                if self.scope.with_list
                    && self.list.is_none()
                    && let Some(state) = &mut batch.state
                {
                    state.list_pending = true;
                }
                // Coalesce live updates without delaying the opening page or
                // throttling pages already stored for replay.
                if !opening && !has_backlog {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                return Ok(Some(batch));
            }
            tokio::select! {
                () = self.s.shutdown.cancelled() => return Ok(None),
                result = self.changes.changed() => if result.is_err() { return Ok(None); },
                // Recover writes by an external maintenance process; normal
                // delivery is notification driven. Transport owns revocation.
                () = tokio::time::sleep_until(self.list_refresh_at.unwrap_or_else(|| Instant::now() + Duration::from_secs(15)).into()) => {
                    if self.list_refresh_at.is_none() && self.scope.carries_list() {
                        self.s.conversation_lists.invalidate(&self.scope.account);
                    }
                },
            }
        }
    }

    /// A compact stream compares its state without the list: the connection's first
    /// list is sent whole, later ones only as the conversations that changed.
    fn take_list(&mut self, state: &mut State) -> Result<ListUpdate> {
        let Some(chats) = state.chats.take() else {
            return Ok((None, None));
        };
        let Some(previous) = self.list.replace(chats.clone()) else {
            return Ok((Some(chats), None));
        };
        if Arc::ptr_eq(&previous, &chats) {
            return Ok((None, None));
        }
        let changes = ChatChanges::between(&previous, &chats);
        // A bulk update can exceed the same event limit as an opening list.
        // Fall back to an atomic paged snapshot, preserving the new order.
        if self.paged
            && let Some(delta) = &changes
            && requires_list_pages(delta.upserts.len(), delta)?
        {
            return Ok((Some(chats), None));
        }
        Ok((None, changes))
    }

    /// Reads the next page; returns a batch when it carries anything new.
    async fn poll(&mut self) -> Result<Option<(Batch, bool)>> {
        let mut current = match self.pending.take() {
            Some(first) => first,
            None => self.read(self.cursor, self.history.clone()).await?,
        };
        let run_changed = self.previous.as_ref().is_some_and(|previous| {
            previous.execution["chatId"] != current.state.execution["chatId"]
        });
        if run_changed {
            current = self.read(0, None).await?;
        }
        if current.draining_cards
            && current.entries.is_empty()
            && let Some(range) = current.cards.take()
        {
            let expected = current.history.clone();
            let mut next = range.clone();
            let scope = self.scope.clone();
            let window = self.window;
            let continuation = self
                .s
                .store
                .read(move |db| {
                    let tx = rusqlite::Transaction::new_unchecked(
                        db.0,
                        rusqlite::TransactionBehavior::Deferred,
                    )?;
                    let db = Db(&tx);
                    let chat = if scope.single_chat() {
                        crate::chats::public_stream_detail(&db, &scope.id, window)?
                    } else {
                        Value::Null
                    };
                    if !crate::conversation_lifecycle::is_active(&chat)
                        || text(&chat, "id") != next.run
                    {
                        return Ok(None);
                    }
                    let (first, _) = event_bounds(&db, &next.run)?;
                    if expected != history_token(&db, &next.run, first)? {
                        return Err(Error::conflict(
                            "History changed while reading timeline cards.",
                        ));
                    }
                    let (entries, more) = next.read(&db)?;
                    Ok(Some((entries, more, next)))
                })
                .await?;
            if let Some((entries, more, next)) = continuation {
                current.entries = entries;
                if more {
                    current.cards = Some(next);
                }
            } else {
                current = self.read(0, None).await?;
                current.reset = true;
            }
        }
        self.list_refresh_at = current.list_refresh_at;
        let reset = current.reset || run_changed;
        if reset {
            self.cursor = 0;
        }
        self.history = Some(current.history.clone());
        let (full_list, chat_changes) = self.take_list(&mut current.state)?;
        let changed = self.previous.as_ref() != Some(&current.state);
        let state = (changed || full_list.is_some()).then(|| State {
            chats: full_list.or_else(|| current.state.chats.clone()),
            ..current.state.clone()
        });
        if current.draining_cards && !current.entries.is_empty() {
            let (entries, large_entries) = split_large(std::mem::take(&mut current.entries))?;
            self.replies.forget(&large_entries);
            let batch = Batch {
                events: Vec::new(),
                entries: self.replies.encode(entries, reset),
                large_entries,
                reset,
                more: true,
                history: current.history.clone(),
                oldest: current.oldest,
                has_older: current.oldest.map(|_| current.has_older),
                state,
                chat_changes,
            };
            current.reset = false;
            current.oldest = None;
            current.draining_cards = current.cards.is_some();
            self.previous = Some(current.state.clone());
            self.pending = Some(current);
            return Ok(Some((batch, true)));
        }
        let has_events = !current.events.is_empty() || !current.entries.is_empty();
        self.cursor = current.events.last().map_or(self.cursor, |e| e.id);
        let (entries, large_entries) = split_large(current.entries)?;
        self.replies.forget(&large_entries);
        let batch = Batch {
            events: ui_events(
                current.events,
                if current.fold {
                    wire::Shape::Window
                } else {
                    wire::Shape::Live
                },
            ),
            entries: self.replies.encode(entries, reset),
            large_entries,
            reset,
            more: current.more,
            history: current.history,
            oldest: current.oldest,
            has_older: current.oldest.map(|_| current.has_older),
            state,
            chat_changes,
        };
        self.previous = Some(current.state);
        if !(batch.state.is_some() || batch.chat_changes.is_some() || has_events || reset) {
            return Ok(None);
        }
        let has_backlog = batch.more;
        Ok(Some((batch, has_backlog)))
    }
}

/// Activity a reader opens: a folded run of finished calls or a subagent's steps.
pub async fn activity(s: &Service, id: &str, input: &Input) -> Result<Value> {
    uuid(id)?;
    let args: cairn_contracts::ReadChatActivityInput =
        serde_json::from_value(input.body.clone()).map_err(|e| Error::bad(e.to_string()))?;
    args.validate().map_err(Error::bad)?;
    let id = id.to_owned();
    s.store
        .read(move |db| {
            let tx = rusqlite::Transaction::new_unchecked(
                db.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let db = Db(&tx);
            let chat = crate::chats::history_run(&db, &id)?;
            if chat != args.chat_id.to_string() {
                return Err(Error::conflict(
                    "Conversation history changed. Reconnect before reading activity.",
                ));
            }
            crate::conversation_lifecycle::require_active_run(&db, &chat)?;
            Ok(serde_json::to_value(activity_page(&db, &args)?)?)
        })
        .await
}

/// The activity page that the UI, public MCP and agent tool read alike.
pub(crate) fn activity_page(
    db: &Db<'_>,
    args: &cairn_contracts::ReadChatActivityInput,
) -> Result<cairn_contracts::ChatActivityPage> {
    let chat = args.chat_id.to_string();
    let (events, mut next_after, mut has_more) =
        db.activity_events(&chat, args.after, args.before, &args.parent_ids)?;
    let mut events = ui_events(events, wire::Shape::Opened);
    if let Some(first) = args.finished_from {
        events = wire::finished_calls(events, first);
        // A call whose start an earlier page of the range read keeps that start.
        let starts = db.call_starts(&chat, first, next_after.max(first))?;
        for event in &mut events {
            wire::start_at_earliest(event, &starts);
        }
    }

    // Stub very large events, read whole with event-content, and keep each page within
    // the size that agent tools return.
    let mut bytes = 0;
    let mut kept = Vec::with_capacity(events.len());
    for mut event in events {
        if crate::validation::encoded_size(&event)? > ACTIVITY_EVENT_BYTES {
            event.text.clear();
            event.payload = Some(
                serde_json::value::to_raw_value(&serde_json::json!({"_cairnEventContent": true}))
                    .expect("static event reference"),
            );
        }
        let size = crate::validation::encoded_size(&event)?;
        if !kept.is_empty() && bytes + size > PAGE_BYTES {
            next_after = kept
                .last()
                .map_or(next_after, |kept: &crate::store::Event| kept.id);
            has_more = true;
            break;
        }
        bytes += size;
        kept.push(event);
    }
    Ok(cairn_contracts::ChatActivityPage {
        events: kept,
        next_after,
        has_more,
    })
}

/// A conversation's opening batches, read ahead of opening it, as a hovered Fil row
/// does. The reader saves them as its copy and resumes the stream from `cursor`.
pub async fn opening(s: Arc<Service>, id: &str, input: &Input) -> Result<Value> {
    uuid(id)?;
    let account = crate::reads::account(input)?;
    crate::reads::begin(&s, account).await?;
    let scope = Scope::new(id, account);
    let request = Request {
        after: 0,
        expected: None,
        window: true,
        recent: false,
        resume: false,
    };
    let first = page(&s, scope.clone(), request).await?;
    let mut subscription = Subscription {
        changes: s.store.subscribe(),
        s,
        scope,
        paged: false,
        window: true,
        cursor: 0,
        pending: Some(first),
        previous: None,
        list: None,
        history: None,
        replies: Replies::default(),
        read_at: Instant::now(),
        list_refresh_at: None,
    };
    let mut batches = Vec::new();
    // Oversized windows drain their cards over several batches.
    while batches.len() < OPENING_BATCHES {
        let Some((batch, backlog)) = subscription.poll().await? else {
            break;
        };
        batches.push(serde_json::to_value(batch)?);
        if !backlog {
            break;
        }
    }
    Ok(serde_json::json!({ "batches": batches, "cursor": subscription.cursor }))
}

/// Backwards pages use full persisted snapshots, never connection-local deltas.
/// They need only the run and its events, not the metadata a stream carries.
pub async fn history(s: &Service, id: &str, input: &Input) -> Result<Value> {
    uuid(id)?;
    let before = input.number("before", i64::MAX, 1, i64::MAX)?;
    let expected = input.query.get("history").cloned();
    if expected
        .as_ref()
        .is_none_or(|v| v.len() > MAX_HISTORY_VERSION)
    {
        return Err(Error::bad("A history revision is required."));
    }
    let id = id.to_owned();
    let page = s
        .store
        .read(move |db| {
            let tx = rusqlite::Transaction::new_unchecked(
                db.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let db = Db(&tx);
            let chat = crate::chats::history_run(&db, &id)?;
            let mut page = history_page(&db, &chat, before, expected.as_deref().unwrap(), true)?;
            let from = if page.has_older { page.oldest } else { 0 };
            let (entries, limited) = crate::timeline::between_bounded(&db, &chat, from, before)?;
            if limited {
                page.oldest = entries
                    .first()
                    .expect("a bounded history page must advance")
                    .position;
                page.has_older = true;
                page.events.retain(|event| event.id >= page.oldest);
            }
            (page.entries, page.large_entries) = split_large(entries)?;
            page.events = ui_events(std::mem::take(&mut page.events), wire::Shape::Window);
            Ok(page)
        })
        .await?;
    Ok(serde_json::to_value(page)?)
}

/// Fetch a referenced oversized card in bounded, checksum-verified chunks.
pub async fn content(s: &Service, id: &str, input: &Input) -> Result<Value> {
    uuid(id)?;
    let input: cairn_contracts::ReadLargeTimelineInput =
        serde_json::from_value(input.body.clone())?;
    if input.snapshot.id.is_empty()
        || input.snapshot.id.chars().count() > 1024
        || !(0..=9_007_199_254_740_991).contains(&input.offset)
        || crate::validation::encoded_size(&input.snapshot)? > PAGE_BYTES
    {
        return Err(Error::bad("Invalid timeline entry."));
    }
    if input.sha256.as_ref().is_some_and(|value| {
        value.len() != 64
            || !value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        return Err(Error::bad("Invalid content checksum."));
    }
    let id = id.to_owned();
    s.store
        .read(move |db| {
            let tx = rusqlite::Transaction::new_unchecked(
                db.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let db = Db(&tx);
            let chat = crate::chats::history_run(&db, &id)?;
            let args: cairn_contracts::ReadChatContentInput =
                serde_json::from_value(serde_json::json!({
                    "chatId": chat,
                    "entryId": input.snapshot.id,
                    "offset": input.offset,
                    "sha256": input.sha256,
                }))?;
            let snapshot = crate::timeline::snapshot_from_source(&db, &chat, input.snapshot)?;
            crate::mcp_server::chunk_chat_content(&serde_json::to_string(&snapshot)?, &args)
        })
        .await
}

/// Read a source event through the same bounded content chunks used by public tools.
pub async fn event_content(s: &Service, id: &str, input: &Input) -> Result<Value> {
    uuid(id)?;
    let args: cairn_contracts::ReadChatContentInput = serde_json::from_value(input.body.clone())?;
    if args
        .event_id
        .is_none_or(|id| !(1..=9_007_199_254_740_991).contains(&id))
        || args.entry_id.is_some()
        || args.table_index.is_some()
        || args.timeline_snapshot.is_some()
        || !(0..=9_007_199_254_740_991).contains(&args.offset)
        || args.sha256.as_ref().is_some_and(|sha| {
            sha.len() != 64
                || !sha
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return Err(Error::bad("Invalid event content reference."));
    }
    let id = id.to_owned();
    s.store
        .read(move |db| {
            let tx = rusqlite::Transaction::new_unchecked(
                db.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let db = Db(&tx);
            let chat = crate::chats::history_run(&db, &id)?;
            if chat != args.chat_id.to_string() {
                return Err(Error::conflict(
                    "Conversation history changed. Reconnect before reading content.",
                ));
            }
            crate::conversation_lifecycle::require_active_run(&db, &chat)?;
            crate::mcp_server::read_chat_event_content(&db, &args)
        })
        .await
}

/// The UI receives a reply through its timeline card, never as raw snapshots;
/// other events the timeline presents remain boundaries of unconverted families.
/// Calls arrive summarized (see [`wire`]), shaped for the page's purpose.
pub fn ui_events(events: Vec<crate::store::Event>, shape: wire::Shape) -> Vec<crate::store::Event> {
    wire::page(events, shape)
        .into_iter()
        .filter_map(|mut event| {
            let (reply, covered) = crate::timeline::presentation(&event);
            event.timeline = covered;
            if !reply
                && crate::validation::encoded_size(&event)
                    .is_ok_and(|size| size > PAGE_BYTES - 1024)
                && event.payload.as_ref().is_some_and(|payload| {
                    serde_json::from_str::<Value>(payload.get())
                        .ok()
                        .is_some_and(|payload| {
                            payload.pointer("/item/type").and_then(Value::as_str)
                                == Some("proposed_plan")
                        })
                })
            {
                event.text.clear();
                event.payload = Some(
                    serde_json::value::to_raw_value(
                        &serde_json::json!({"_cairnEventContent": true}),
                    )
                    .expect("static event reference"),
                );
            }
            (!reply).then_some(event)
        })
        .collect()
}

/// A large card is fetched separately; the reference contains no partial content.
fn split_large(
    entries: Vec<TimelineEntry>,
) -> Result<(Vec<TimelineEntry>, Vec<LargeTimelineReference>)> {
    let mut complete = Vec::new();
    let mut large = Vec::new();
    for entry in entries {
        if crate::validation::encoded_size(&entry)? <= PAGE_BYTES - 1024 {
            complete.push(entry);
            continue;
        }
        large.push(large_reference(entry));
    }
    Ok((complete, large))
}

/// Remove source-owned fields while retaining the exact card revision metadata.
pub(crate) fn large_reference(mut entry: TimelineEntry) -> LargeTimelineReference {
    match &mut entry.content {
        TimelineContent::UserMessage {
            text,
            message_id,
            received_by,
            question_id,
            sent_at,
            attachments,
            plan,
        } => {
            text.clear();
            *plan = false;
            *message_id = None;
            *received_by = None;
            *question_id = None;
            *sent_at = 0;
            attachments.clear();
        }
        TimelineContent::AgentMessage { item_id, text, .. } => {
            item_id.clear();
            text.clear();
        }
        TimelineContent::Notice { notice } => {
            if let Some(detail) = &mut notice.detail {
                detail.clear();
            }
            if let Some(status) = &mut notice.status {
                status.clear();
            }
            if let Some(quota) = &mut notice.quota {
                quota.message.clear();
            }
            if let Some(retry) = &mut notice.engine_retry
                && let Some(reason) = &mut retry.reason
            {
                reason.clear();
            }
            if let Some(limit) = &mut notice.usage_limit {
                limit.status.clear();
                if let Some(window) = &mut limit.window {
                    window.clear();
                }
            }
            if let Some(level) = &mut notice.level {
                level.clear();
            }
            if let Some(account) = &mut notice.account {
                account.agent.clear();
                account.name.clear();
            }
            notice.tasks.clear();
            notice.task_ids.clear();
        }
    }
    LargeTimelineReference { snapshot: entry }
}

/// Wire-only compression of streaming replies. Persisted cards and history pages
/// keep complete text; a new connection or reset always receives whole cards.
#[derive(Default)]
struct Replies(HashMap<String, (String, Option<String>, bool)>);

impl Replies {
    fn forget(&mut self, entries: &[LargeTimelineReference]) {
        for entry in entries {
            self.0.remove(&entry.snapshot.id);
        }
    }

    fn encode(&mut self, entries: Vec<TimelineEntry>, reset: bool) -> Vec<TimelineChange> {
        if reset {
            self.0.clear();
        }
        entries
            .into_iter()
            .map(|entry| {
                let TimelineContent::AgentMessage {
                    text,
                    state,
                    via,
                    echo,
                    ..
                } = &entry.content
                else {
                    return TimelineChange::Upsert {
                        entry: Box::new(entry),
                    };
                };
                let previous = self.0.remove(&entry.id);
                let suffix = previous.as_ref().and_then(|(sent, sent_via, sent_echo)| {
                    (*state == TimelineState::Running && sent_via == via && sent_echo == echo)
                        .then(|| text.strip_prefix(sent.as_str()))
                        .flatten()
                });
                let change = match suffix {
                    Some(suffix) => TimelineChange::Append {
                        id: entry.id.clone(),
                        revision: entry.revision,
                        source: entry.source,
                        updated_at: entry.updated_at,
                        text: suffix.to_owned(),
                    },
                    None => TimelineChange::Upsert {
                        entry: Box::new(entry.clone()),
                    },
                };
                // Only a reply still streaming can grow; a finished one is sent whole.
                if *state == TimelineState::Running {
                    self.0.insert(entry.id, (text.clone(), via.clone(), *echo));
                }
                change
            })
            .collect()
    }
}

/// Both the UI's backwards pages and the agent capability read the same snapshot.
pub(crate) fn history_page(
    db: &Db<'_>,
    run: &str,
    before: i64,
    expected: &str,
    summarized: bool,
) -> Result<HistoryPage> {
    let (first, _) = event_bounds(db, run)?;
    let history = history_token(db, run, first)?;
    if expected != history {
        return Err(Error::conflict(
            "History changed. Reconnect before loading older messages.",
        ));
    }
    // A summarized page continues below the subagent steps it skipped.
    let (events, has_older, oldest) = if summarized {
        let window = db.ui_events_before(run, before)?;
        let oldest = window.events.first().map_or(before, |event| event.id);
        (window.events, window.more, oldest.min(window.oldest))
    } else {
        let (events, has_older) = db.events_before(run, before)?;
        let oldest = events.first().map_or(before, |event| event.id);
        (events, has_older, oldest)
    };
    Ok(HistoryPage {
        oldest,
        events,
        entries: Vec::new(),
        large_entries: Vec::new(),
        history,
        has_older,
    })
}
