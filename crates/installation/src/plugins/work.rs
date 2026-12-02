//! Durable work for delegated connections: admission of external messages, the event
//! queue plugins consume, conversation submission and correlated replies.
use super::{
    capabilities::Context,
    connections::{AccessMode, Connection, Label, authorize, ensure_owner, external_id, label},
};
use crate::{
    config::{id, now},
    error::{Error, Result},
    service::Service,
    store::Db,
    validation::text,
};
use cairn_plugin_api::Manifest;
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use super::queues::{Delivery, Event};

/// Event names the host sends itself; packages can't admit messages under them.
pub const RESERVED: &[&str] = &[
    "start",
    "socket",
    "timer",
    "reply",
    "progress",
    "question",
    "access_requested",
    "view",
    "action",
    "test",
    "form",
    "command",
    "tool",
];

/// A message a transport received for a connection, already scoped by the transport.
pub struct Inbound {
    /// The event plugins receive: `message`, or e.g. `interaction` for buttons.
    pub kind: String,
    /// The platform's message ID, used for deduplication and replies.
    pub id: String,
    pub author: super::connections::Label,
    /// Routing information plugins need to answer (channel, bot ID…). Never content.
    pub context: Value,
    /// What the person wrote, stored only for allowed people.
    pub body: Value,
}

fn merge(base: &Value, extra: &Value) -> Value {
    let mut value = base.clone();
    if let (Some(target), Some(source)) = (value.as_object_mut(), extra.as_object()) {
        for (key, item) in source {
            target.insert(key.clone(), item.clone());
        }
    }
    value
}

pub(crate) fn enqueue(
    db: &Db<'_>,
    connection: &Connection,
    name: &str,
    payload: &Value,
    author: Option<&str>,
) -> Result<()> {
    db.save_plugin_event(&Event {
        id: id(),
        instance_id: connection.id.clone(),
        revision: connection.revision.clone(),
        name: name.into(),
        payload: payload.clone(),
        author_id: author.map(str::to_owned),
        attempts: 0,
        created_at: now(),
        next_attempt_at: now(),
    })?;
    Ok(())
}

/// Fast durable ingress. Messages from people who aren't allowed are discarded before
/// their content is stored; approval mode records only who asked.
pub async fn accept(s: &Service, connection: &Connection, inbound: Inbound) -> Result<bool> {
    // Allowlists only change with a new revision (or shrink), so this snapshot is a
    // superset: strangers are dropped without touching storage or owner authority.
    if connection.access_mode == AccessMode::Allowlist
        && !connection.user_ids.contains(&inbound.author.id)
    {
        return Ok(false);
    }
    ensure_owner(s, connection).await?;
    let expected = connection.clone();
    s.store
        .transaction(move |db| {
            let current = authorize(db, &expected)?;
            let author = json!({ "id": inbound.author.id, "name": label(&inbound.author.name) });
            // The host's identity fields always win over the package's own.
            let identity = json!({ "id": inbound.id, "author": author });
            let base = merge(&inbound.context, &identity);
            if !current.allows(&inbound.author.id) {
                if current.access_mode == AccessMode::Requests && inbound.kind == "message" {
                    request(db, &current, &inbound.author, &base)?;
                }
                return Ok(false);
            }
            let dedupe = format!("plugin-seen:{}:{}", current.id, inbound.id);
            if db.kv(&dedupe)?.is_some() {
                return Ok(false);
            }
            let pending = db.plugin_events(&current.id, i64::MAX)?.len();
            if pending >= 50 {
                return Ok(false);
            }
            enqueue(
                db,
                &current,
                &inbound.kind,
                &merge(&merge(&inbound.context, &inbound.body), &identity),
                Some(&inbound.author.id),
            )?;
            db.set(&dedupe, &json!(true), Some(now() + 30 * 86_400_000))?;
            Ok(true)
        })
        .await
}

/// One request per person. The plugin hears about it once, without message content.
fn request(
    db: &Db<'_>,
    connection: &Connection,
    author: &super::connections::Label,
    payload: &Value,
) -> Result<()> {
    let requests = db.plugin_requests()?;
    if let Some(mut existing) = requests
        .iter()
        .find(|value| value.instance_id == connection.id && value.user_id == author.id)
        .cloned()
    {
        if existing.status == super::state::RequestStatus::Pending {
            existing.mentions = existing.mentions.saturating_add(1);
            existing.updated_at = now();
            db.save_plugin_request(&existing)?;
        }
        return Ok(());
    }
    if requests
        .iter()
        .filter(|value| value.instance_id == connection.id)
        .count()
        >= 50
    {
        return Ok(());
    }
    db.save_plugin_request(&super::state::Request {
        id: id(),
        instance_id: connection.id.clone(),
        user_id: author.id.clone(),
        name: label(&author.name),
        status: super::state::RequestStatus::Pending,
        mentions: 1,
        created_at: now(),
        updated_at: now(),
    })?;
    enqueue(db, connection, "access_requested", payload, None)?;
    db.audit(
        "plugin.access.requested",
        &json!({ "connectionId": connection.id }),
    )
}

/// Events that act for a person: what they wrote or a button they pressed, admitted
/// through `inbound.accept`.
fn personal(event: &Value) -> bool {
    event["authorId"].is_string()
        && event["name"]
            .as_str()
            .is_some_and(|name| !RESERVED.contains(&name))
}

fn size(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |json| json.len())
}

/// `inbound.accept`: a message the package received through its own connection
/// (a socket, or polling with timers). Admission rules apply before anything is kept.
/// Returns whether it was queued for the package.
pub(crate) async fn inbound(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    let kind = match text(args, "kind") {
        "" => "message",
        kind => kind,
    };
    let valid_kind = kind.len() <= 40
        && kind.starts_with(|c: char| c.is_ascii_lowercase())
        && kind
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        && !RESERVED.contains(&kind);
    let id = text(args, "id");
    let author = &args["author"];
    let extra = args.get("context").cloned().unwrap_or_else(|| json!({}));
    let body = args.get("body").cloned().unwrap_or_else(|| json!({}));
    if !valid_kind
        || id.is_empty()
        || id.len() > 200
        || id.chars().any(char::is_control)
        || !external_id(text(author, "id"))
        || !extra.is_object()
        || !body.is_object()
        || size(&extra) > 8192
        || size(&body) > 262_144
    {
        return Err(Error::bad("Invalid inbound message."));
    }
    let inbound = Inbound {
        kind: kind.to_owned(),
        id: id.to_owned(),
        author: Label {
            id: text(author, "id").to_owned(),
            name: label(text(author, "name")),
        },
        context: extra,
        body,
    };
    Ok(json!(accept(s, &context.connection, inbound).await?))
}

fn binding(connection: &Connection, author: &str, thread: &str, shared: bool) -> String {
    let thread = crate::auth::hex_digest(thread);
    if shared {
        // A shared thread (e.g. a Discord thread) is one conversation for everyone
        // allowed on this connection who writes in it.
        format!("plugin-chat:{}:thread:{thread}", connection.id)
    } else {
        // Otherwise the author is part of the key: a plugin chooses threads, never people.
        format!("plugin-chat:{}:{author}:{thread}", connection.id)
    }
}

fn admit(db: &Db<'_>, expected: &Connection, event: &Value) -> Result<(Connection, String)> {
    let connection = authorize(db, expected)?;
    let author = text(event, "authorId").to_owned();
    if !connection.allows(&author) || event["revision"] != connection.revision {
        return Err(Error::forbidden("This person is no longer allowed."));
    }
    Ok((connection, author))
}

fn origin(context: &Context) -> crate::native::policy::Origin {
    use crate::native::policy::{Origin, PluginOrigin};
    if context
        .connection
        .native_authority
        .as_ref()
        .is_none_or(|grant| grant.native_provenance_unknown)
    {
        return Origin::Unknown;
    }
    Origin::Plugin(PluginOrigin {
        connection: context.connection.id.clone(),
        revision: context.connection.revision.clone(),
        author: text(&context.event, "authorId").to_owned(),
    })
}

const REPLAY_NOT_APPLICABLE: &str = "plugin_replay_not_applicable";

fn plugin_replay_allowed(chat: &Value) -> bool {
    chat["cancelledByDeletion"] != true
        && chat["sessionRestartRequested"] != true
        && chat["environmentState"].is_null()
}

fn restart_holds_plugin_queue(db: &Db<'_>, chat: &Value) -> Result<bool> {
    if chat["sessionRestartRequested"] == true {
        return Ok(true);
    }
    Ok(chat["environmentState"] == "expired"
        && chat["runId"]
            .as_str()
            .map(|run| db.retired_restart_paused(run))
            .transpose()?
            .unwrap_or(false))
}

fn replay_unavailable() -> Error {
    Error::coded(
        409,
        REPLAY_NOT_APPLICABLE,
        "This conversation is awaiting new input.",
    )
}

fn require_plugin_replay(db: &Db<'_>, chat_id: &str) -> Result<Value> {
    let chat = db
        .conversation_boundary(chat_id)?
        .ok_or_else(|| Error::not_found("Conversation no longer exists."))?;
    if plugin_replay_allowed(&chat) {
        return Ok(chat);
    }
    Err(replay_unavailable())
}

#[derive(PartialEq, Eq)]
enum HeldTurn {
    None,
    Replay,
    Pause,
    VerifiedOffer,
    AwaitingInventory,
}

impl HeldTurn {
    fn pauses_queue(&self) -> bool {
        matches!(self, Self::Pause | Self::VerifiedOffer)
    }
}

fn held_turn(db: &Db<'_>, chat_id: &str, run: &Value) -> Result<HeldTurn> {
    let chat = crate::chats::conversation(db, chat_id)?;
    let offer_pause = db.retained_plugin_offer_pause(chat_id, run)?;
    if offer_pause == Some(false) && !chat.paused {
        // The person released this exact queue after settling its old input.
        return Ok(HeldTurn::None);
    }
    if offer_pause != Some(false) {
        if (chat.paused && offer_pause == Some(true))
            || crate::conversation_lifecycle::has_retained_session_restart(db, &chat, Some(run))?
        {
            return Ok(HeldTurn::VerifiedOffer);
        }
        if crate::conversation_lifecycle::retained_session_verification_pending(db, &chat, run)? {
            return Ok(HeldTurn::AwaitingInventory);
        }
    }
    if crate::conversation_lifecycle::queued_plugin_inventory_pause(db, &chat, run)? {
        return Ok(HeldTurn::Pause);
    }
    let run_id = text(run, "id");
    let message_held =
        crate::chats::turn_held(db, chat_id, run)? && !crate::chats::turn_returned(db, run_id)?;
    if message_held
        && crate::conversation_lifecycle::required_retained_workspace_absent(db, &chat, run)?
    {
        return Ok(HeldTurn::Pause);
    }
    if (chat.paused || message_held)
        && let Some(state) = db
            .run_state(run_id)?
            .filter(|state| state.status.is_resumable())
        && crate::worker::checkpoint::RunCheckpoint::load_in(db, run_id)?.is_some_and(|saved| {
            saved.required_native_workspace_node.is_some()
                || saved.retained_codex_replay_refused(run)
        })
        && !crate::worker::control::has_saved_work_resume(db, run, &state)?
    {
        // A retained restart may have reached the engine without saving a session.
        // Keep later input held until the person explicitly resumes the queue.
        return Ok(HeldTurn::Pause);
    }
    Ok(if message_held {
        HeldTurn::Replay
    } else {
        HeldTurn::None
    })
}

/// Hourly counters to increment when the submission is accepted.
struct Counters {
    counts: Vec<(String, u64)>,
    expires_at: i64,
}

impl Counters {
    fn increment(&self, db: &Db<'_>) -> Result<()> {
        for (key, count) in &self.counts {
            db.set(key, &json!(count + 1), Some(self.expires_at))?;
        }
        Ok(())
    }
}

fn limits(db: &Db<'_>, connection: &Connection, author: &str, time: i64) -> Result<Counters> {
    let hour = time / 3_600_000;
    let used = |key: &str| -> Result<u64> {
        Ok(db
            .kv_as_at::<Value>(key, time)?
            .and_then(|value| value.as_u64())
            .unwrap_or(0))
    };
    let rate_key = format!("plugin-rate:{}:{hour}", connection.id);
    let count = used(&rate_key)?;
    if count >= u64::from(connection.max_messages_per_hour) {
        return Err(Error::too_many_requests(
            "Connection message limit reached.",
        ));
    }
    let mut counters = vec![(rate_key, count)];
    // When anyone can write, nobody may use up the whole connection alone.
    if connection.access_mode == AccessMode::Everyone {
        let key = format!("plugin-rate:{}:{author}:{hour}", connection.id);
        let personal = used(&key)?;
        if personal >= u64::from(connection.max_per_person_per_hour) {
            return Err(Error::too_many_requests("Personal message limit reached."));
        }
        counters.push((key, personal));
    }
    let outstanding = db.plugin_deliveries(&connection.id, i64::MAX)?.len();
    if outstanding >= 20 {
        return Err(Error::too_many_requests(
            "Connection has too much pending work.",
        ));
    }
    Ok(Counters {
        counts: counters,
        expires_at: (hour + 1) * 3_600_000,
    })
}

/// Files a person attached, fetched from hosts the plugin declares (at most four,
/// 10 MB each). Fetching happens before any conversation changes.
async fn download(
    s: &Service,
    manifest: &Manifest,
    files: &Value,
) -> Result<Vec<(String, Vec<u8>)>> {
    let files = files.as_array().cloned().unwrap_or_default();
    if files.len() > 4 {
        return Err(Error::bad("Attach up to four files."));
    }
    let mut downloaded = Vec::new();
    for file in files {
        let target = super::capabilities::target(s, manifest, text(&file, "url"), "https")?;
        let response = s
            .plugins
            .http
            .get(target)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| Error::bad_gateway("The attachment is unavailable."))?;
        if !response.status().is_success()
            || response.content_length().unwrap_or(0) > crate::attachments::MAX_FILE as u64
        {
            return Err(Error::bad(
                "The attachment is unavailable or larger than 10 MB.",
            ));
        }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = futures_util::StreamExt::next(&mut stream).await {
            let chunk = chunk.map_err(|_| Error::bad_gateway("The attachment was interrupted."))?;
            if bytes.len() + chunk.len() > crate::attachments::MAX_FILE {
                return Err(Error::too_large("Attachments must be 10 MB or smaller."));
            }
            bytes.extend_from_slice(&chunk);
        }
        let name = label(text(&file, "name"));
        downloaded.push((
            if name.is_empty() {
                "attachment".into()
            } else {
                name
            },
            bytes,
        ));
    }
    Ok(downloaded)
}

/// `conversations.submit`: only while handling a `message` event, on behalf of that
/// event's author. Identity and routing come from ingress, never from script arguments.
pub async fn submit(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    let (expected, event) = (&context.connection, &context.event);
    if event["name"] != "message" {
        return Err(Error::forbidden(
            "Conversations start only from a received message.",
        ));
    }
    ensure_owner(s, expected).await?;
    let origin = origin(context);
    crate::native::policy::refresh_agent(s, &expected.agent_id).await?;
    let content = text(args, "text").trim().to_owned();
    let thread = text(args, "thread").to_owned();
    let shared = args["shared"] == true;
    let reply = args.get("reply").cloned().unwrap_or(Value::Null);
    if content.len() > 50_000
        || thread.chars().count() > 200
        || (shared && thread.is_empty())
        || serde_json::to_string(&reply)?.len() > 4096
    {
        return Err(Error::bad("Invalid conversation message."));
    }
    let files = download(s, &context.manifest, &args["files"]).await?;
    if content.is_empty() && files.is_empty() {
        return Err(Error::bad("Write a message or attach a file."));
    }
    let external_id = text(&event["payload"], "id").to_owned();
    let dedupe = format!("plugin-submitted:{}:{external_id}", expected.id);

    // Resolve (or start) the conversation first, so attachments can be stored in it.
    let resolved = {
        let plugins = s.plugins.clone();
        let (expected, event, dedupe, thread, origin) = (
            expected.clone(),
            event.clone(),
            dedupe.clone(),
            thread.clone(),
            origin.clone(),
        );
        s.store
            .transaction(move |db| {
                let (connection, author) = admit(db, &expected, &event)?;
                if let Some(receipt) = db.kv(&dedupe)? {
                    return Ok(Err(receipt));
                }
                limits(db, &connection, &author, plugins.rate_limit_now())?;
                let binding_key = binding(&connection, &author, &thread, shared);
                let bound = db.kv(&binding_key)?.and_then(|value| value.as_str().map(str::to_owned));
                let usable = bound
                    .as_deref()
                    .and_then(|id| db.conversation_boundary(id).ok().flatten())
                    .filter(|chat| {
                        crate::conversation_lifecycle::is_active(chat)
                            && chat["agentId"] == connection.agent_id
                            && chat["projectId"]
                                == serde_json::to_value(&connection.project_id).unwrap_or(Value::Null)
                    });
                let usable = match usable {
                    Some(chat) => {
                        let previous = db.run(text(&chat, "runId"))?;
                        let agent = db.agent_snapshot(&connection.agent_id)?
                            .ok_or_else(|| Error::forbidden("Agent no longer exists."))?;
                        let compatible = previous.as_ref().is_none_or(|run| {
                            crate::service::covers(&agent, &run["snapshot"]["agent"])
                        }) && (!crate::native::policy::supports(&agent, "native")
                            || crate::native::policy::chat_grant(db, &chat, &origin).is_ok());
                        compatible.then_some(chat)
                    }
                    None => None,
                };
                let chat = match usable {
                    Some(chat) => chat,
                    None => crate::chats::create_as(
                        db,
                        json!({ "agentId": connection.agent_id, "projectId": connection.project_id }),
                        &origin,
                    )?,
                };
                let chat_id = text(&chat, "id").to_owned();
                db.set(&binding_key, &json!(chat_id), None)?;
                let owner_key = format!("plugin-conversation:{chat_id}");
                let started_by = db
                    .kv(&owner_key)?
                    .and_then(|owner| owner["startedBy"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| author.clone());
                db.set(
                    &owner_key,
                    &json!({ "connectionId": connection.id, "thread": thread, "startedBy": started_by }),
                    None,
                )?;
                Ok(Ok(chat_id))
            })
            .await?
    };
    let chat_id = match resolved {
        Ok(chat_id) => chat_id,
        Err(receipt) => return Ok(receipt),
    };
    // A stopped turn whose own message is still held is recovered by Cairn's resume path,
    // which also restores the checkpoint budget. Otherwise the plugin's message starts the
    // next turn, as a person's does (ADR-0091).
    let chat = s.conversation_boundary(&chat_id).await?;
    if let Some(run_id) = chat["runId"].as_str() {
        let run = s.store.run(run_id).await?;
        let held = s
            .store
            .read({
                let (chat_id, run) = (chat_id.clone(), run.clone());
                move |db| held_turn(db, &chat_id, &run)
            })
            .await?;
        if crate::run_status::RunStatus::of(&run)
            .is_some_and(crate::run_status::RunStatus::is_resumable)
            && plugin_replay_allowed(&chat)
            && held == HeldTurn::Replay
        {
            let expected = expected.clone();
            let event = event.clone();
            let origin = origin.clone();
            let resumed = run_id.to_owned();
            let replay_chat = chat_id.clone();
            if let Err(error) = s
                .worker
                .resume_authorized(s, run_id, move |db| {
                    admit(db, &expected, &event)?;
                    crate::native::policy::authorize_run_in(db, &resumed, &origin)?;
                    let current_chat = require_plugin_replay(db, &replay_chat)?;
                    let Some(current) = db.run(&resumed)? else {
                        return Err(replay_unavailable());
                    };
                    if current_chat["runId"] != resumed
                        || current["status"] != run["status"]
                        || current["finishedAt"] != run["finishedAt"]
                        || current["chatExecution"]["messageId"]
                            != run["chatExecution"]["messageId"]
                        || held_turn(db, &replay_chat, &current)? != HeldTurn::Replay
                    {
                        return Err(replay_unavailable());
                    }
                    Ok(())
                })
                .await
                && error.code.as_deref() != Some(REPLAY_NOT_APPLICABLE)
            {
                return Err(error);
            }
        }
    }
    let mut attachment_ids = Vec::new();
    for (name, bytes) in files {
        let attachment = id();
        let expected = expected.clone();
        let event = event.clone();
        s.store_attachment_authorized(&chat_id, &attachment, &name, &bytes, move |db| {
            admit(db, &expected, &event).map(|_| ())
        })
        .await?;
        attachment_ids.push(attachment);
    }
    let expected = expected.clone();
    let event = event.clone();
    let plugins = s.plugins.clone();
    let result = s
        .store
        .transaction(move |db| {
            let (connection, author) = admit(db, &expected, &event)?;
            if let Some(receipt) = db.kv(&dedupe)? {
                return Ok(receipt);
            }
            let mut chat = db.conversation_boundary(&chat_id)?
                .ok_or_else(|| Error::not_found("Conversation no longer exists."))?;
            crate::conversation_lifecycle::require_active(&chat)?;
            let message_id = id();
            let held_turn_paused = if plugin_replay_allowed(&chat)
                && let Some(run) = db.run(text(&chat, "runId"))?
                && crate::run_status::RunStatus::of(&run)
                    .is_some_and(crate::run_status::RunStatus::is_resumable)
            {
                let held = held_turn(db, &chat_id, &run)?;
                let inventory_expired = match held {
                    HeldTurn::VerifiedOffer => {
                        db.set_retained_plugin_offer_pause(&chat_id, &run, true)?;
                        crate::conversation_lifecycle::clear_queued_plugin_inventory_wait(
                            db, &chat_id,
                        )?;
                        false
                    }
                    HeldTurn::AwaitingInventory => {
                        crate::conversation_lifecycle::record_queued_plugin_inventory_wait(
                            db, &chat_id, &run, &message_id,
                        )?
                    }
                    _ => false,
                };
                let paused_while_waiting =
                    held == HeldTurn::AwaitingInventory && (chat["paused"] == true || inventory_expired);
                // The replay tried before admission may have lost its exact turn.
                held.pauses_queue() || held == HeldTurn::Replay || paused_while_waiting
            } else {
                false
            };
            if held_turn_paused || !restart_holds_plugin_queue(db, &chat)? {
                chat["paused"] = json!(held_turn_paused);
                db.save_conversation_boundary(&chat)?;
            }
            let counters = limits(db, &connection, &author, plugins.rate_limit_now())?;
            let queued = crate::chats::send_as_in(
                db,
                &chat_id,
                json!({ "id": message_id, "text": content, "attachmentIds": attachment_ids }),
                &origin,
            )?;
            counters.increment(db)?;
            let receipt = json!({ "chatId": chat_id, "messageId": queued["id"] });
            db.set(&dedupe, &receipt, Some(now() + 30 * 86_400_000))?;
            db.save_plugin_delivery(&Delivery {
                id: message_id.clone(), instance_id: connection.id.clone(), revision: connection.revision.clone(),
                chat_id: chat_id.clone(), thread, user_id: author.clone(), reply,
                state: Value::Null, asked: Vec::new(), question_retry_at: std::collections::BTreeMap::new(), progress_at: 0,
                attempts: 0, created_at: now(), next_attempt_at: now(),
            })?;
            let preview = if content.is_empty() { "(attachment)".to_owned() } else { content.chars().take(200).collect() };
            db.save_plugin_activity(&super::state::Activity {
                id: id(), delivery_id: message_id.clone(), instance_id: connection.id.clone(),
                chat_id: chat_id.clone(), user_id: author.clone(), name: text(&event["payload"]["author"], "name").into(),
                preview, status: cairn_contracts::PluginActivityStatus::Working,
                created_at: now(), updated_at: now(),
            })?;
            db.audit(
                "plugin.message.admitted",
                &json!({ "connectionId": connection.id, "chatId": chat_id, "messageId": message_id }),
            )?;
            Ok(receipt)
        })
        .await?;
    s.worker.notify();
    Ok(result)
}

/// A conversation this connection started, named by ID or by its shared thread.
fn conversation(
    db: &Db<'_>,
    connection: &Connection,
    author: &str,
    args: &Value,
) -> Result<String> {
    let chat = match args["conversation"].as_str() {
        Some(chat) => chat.to_owned(),
        None => db
            .kv(&binding(
                connection,
                author,
                text(args, "thread"),
                args["shared"] != false,
            ))?
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or_else(|| Error::not_found("Conversation not found."))?,
    };
    let owner = db.kv(&format!("plugin-conversation:{chat}"))?;
    let Some(owner) = owner.filter(|owner| owner["connectionId"] == connection.id) else {
        return Err(Error::not_found("Conversation not found."));
    };
    // When anyone can write, only listed people and whoever started the conversation
    // may answer for it or stop it.
    if connection.access_mode == AccessMode::Everyone
        && !connection.user_ids.iter().any(|id| id == author)
        && owner["startedBy"] != author
    {
        return Err(Error::forbidden(
            "Only the person who started this conversation can do that.",
        ));
    }
    Ok(chat)
}

/// Checks whether the event's author may control this conversation before a plugin
/// accumulates partial answers. Final answer/cancel effects recheck independently.
pub async fn check(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    if !personal(&context.event) {
        return Err(Error::forbidden("Only a person can control the agent."));
    }
    ensure_owner(s, &context.connection).await?;
    let (expected, event, input) = (
        context.connection.clone(),
        context.event.clone(),
        args.clone(),
    );
    s.store
        .read(move |db| {
            let (connection, author) = admit(db, &expected, &event)?;
            let chat = conversation(db, &connection, &author, &input)?;
            Ok(json!({ "conversation": chat }))
        })
        .await
}

/// `conversations.answer`: answers a pending agent question for a person who is allowed
/// on this connection, in a conversation this connection started.
pub async fn answer(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    if !personal(&context.event) {
        return Err(Error::forbidden("Only a person can answer the agent."));
    }
    ensure_owner(s, &context.connection).await?;
    let (expected, event, input) = (
        context.connection.clone(),
        context.event.clone(),
        args.clone(),
    );
    let chat = s
        .store
        .read(move |db| {
            let (connection, author) = admit(db, &expected, &event)?;
            conversation(db, &connection, &author, &input)
        })
        .await?;
    let question = text(args, "question");
    let mut answers = serde_json::Map::new();
    for (field, value) in args["answers"].as_object().into_iter().flatten() {
        let value = value.as_str().unwrap_or("");
        if field.chars().count() > 200 || value.trim().is_empty() || value.chars().count() > 10_000
        {
            return Err(Error::bad("Invalid answer."));
        }
        answers.insert(field.clone(), json!({ "selected": [], "comment": value }));
    }
    let answered = crate::native::policy::DELEGATION
        .scope(
            origin(context),
            s.question_answer(&chat, question, json!({ "id": id(), "answers": answers })),
        )
        .await?;
    Ok(json!({ "status": answered["status"] }))
}

/// `conversations.cancel`: stops the agent's current work, like Stop in Cairn. The next
/// message from the platform resumes the conversation.
pub async fn cancel(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    if !personal(&context.event) {
        return Err(Error::forbidden("Only a person can stop the agent."));
    }
    ensure_owner(s, &context.connection).await?;
    let (expected, event, input) = (
        context.connection.clone(),
        context.event.clone(),
        args.clone(),
    );
    let chat = s
        .store
        .read(move |db| {
            let (connection, author) = admit(db, &expected, &event)?;
            conversation(db, &connection, &author, &input)
        })
        .await?;
    let detail = s.conversation_boundary(&chat).await?;
    s.chat_pause(&chat, true).await?;
    if let Some(run) = detail["runId"].as_str()
        && crate::run_status::RunStatus::of(&s.store.run(run).await?)
            .is_some_and(crate::run_status::RunStatus::is_active)
        // The run may finish between the check and the request; that is still stopped.
        && let Err(error) = s.worker.cancel(s, run).await
        && error.status != 409
    {
        return Err(error);
    }
    Ok(json!({ "stopped": true, "conversation": chat }))
}

/// Where the admitted message stands in its conversation's run.
enum Turn {
    Waiting,
    Working {
        delivered: i64,
        run: String,
    },
    /// The turn ended at `end`: `completed`, `failed`, or `cancelled` when Cairn stopped it.
    Done {
        delivered: i64,
        end: i64,
        run: String,
        status: &'static str,
    },
    Stopped {
        failed: bool,
    },
}

fn delivery_message_pending(db: &Db<'_>, delivery: &Delivery) -> Result<bool> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT 1 FROM chat_messages
             WHERE chat_id=? AND id=? AND status IN ('queued','sending')",
        )?
        .exists(rusqlite::params![delivery.chat_id, delivery.id])?)
}

fn restart_holds_delivery(
    db: &Db<'_>,
    chat: &Value,
    run: Option<&Value>,
    message_id: &str,
) -> Result<bool> {
    if restart_holds_plugin_queue(db, chat)? {
        return Ok(true);
    }
    let Some(run) = run.filter(|run| {
        plugin_replay_allowed(chat)
            && crate::run_status::RunStatus::of(run)
                .is_some_and(crate::run_status::RunStatus::is_resumable)
    }) else {
        return Ok(false);
    };
    let chat_id = text(chat, "id");
    let held = held_turn(db, chat_id, run)?;
    // The verified retry still owns the original turn. Follow-ups keep their
    // own reply deadline while that turn and its queue remain held.
    let guarded_followup = held == HeldTurn::Replay
        && run["chatExecution"]["messageId"] != message_id
        && crate::worker::checkpoint::RunCheckpoint::load_in(db, text(run, "id"))?
            .is_some_and(|saved| saved.confirmed_retained_codex_startup(run));
    Ok(held.pauses_queue()
        || guarded_followup
        || (held == HeldTurn::AwaitingInventory
            && crate::conversation_lifecycle::queued_plugin_inventory_wait_open(
                db, chat_id, run, message_id,
            )?))
}

/// How long an account wait lasts before a failed turn answers the person.
const ACCOUNT_WAIT_REPLY_MS: i64 = 2 * 60_000;

fn turn(db: &Db<'_>, connection: &Connection, delivery: &Delivery) -> Result<Turn> {
    if delivery.revision != connection.revision || !connection.allows(&delivery.user_id) {
        return Err(Error::forbidden("Reply authorization was revoked."));
    }
    let chat = db
        .conversation_boundary(&delivery.chat_id)?
        .ok_or_else(|| Error::not_found("Conversation no longer exists."))?;
    if !crate::conversation_lifecycle::is_active(&chat) {
        return Err(Error::forbidden("Conversation is no longer active."));
    }
    let run_id = text(&chat, "runId").to_owned();
    if run_id.is_empty() {
        return Ok(Turn::Waiting);
    }
    let delivered: Option<i64> = db.0.query_row(
        "SELECT id FROM events WHERE run_id=?1 AND type='chat.user' AND json_extract(payload,'$.messageId')=?2 ORDER BY id LIMIT 1",
        rusqlite::params![run_id, delivery.id.as_str()], |row| row.get(0),
    ).optional()?;
    let Some(delivered) = delivered else {
        let run = db.run(&run_id)?;
        let recorded_inventory_wait = run
            .as_ref()
            .map(|run| {
                crate::conversation_lifecycle::queued_plugin_inventory_deadline(
                    db,
                    &delivery.chat_id,
                    run,
                    &delivery.id,
                )
            })
            .transpose()?
            .flatten()
            .is_some();
        let waiting_in_queue = chat["paused"] != true || recorded_inventory_wait;
        let awaiting_turn = match &run {
            Some(run) if run["chatExecution"]["messageId"] == delivery.id => false,
            Some(run) if !waiting_in_queue => {
                // A follow-up admitted before the failure may have no inventory
                // record. It retains its own reply deadline through session recovery.
                crate::conversation_lifecycle::retained_codex_session_lookup_failed(run)
                    || crate::conversation_lifecycle::guarded_codex_restart_pending(
                        db,
                        &crate::chats::conversation(db, &delivery.chat_id)?,
                        Some(run),
                    )?
            }
            _ => waiting_in_queue,
        };
        if (awaiting_turn || restart_holds_delivery(db, &chat, run.as_ref(), &delivery.id)?)
            && delivery_message_pending(db, delivery)?
        {
            return Ok(Turn::Waiting);
        }
        // Queued requests can fail before their message reaches the agent.
        return Ok(match run.as_ref().and_then(|run| run["status"].as_str()) {
            Some("failed" | "interrupted") => Turn::Stopped { failed: true },
            Some("cancelled") => Turn::Stopped { failed: false },
            _ => Turn::Waiting,
        });
    };
    let mut statement = db.0.prepare(
        "SELECT id, CASE WHEN type<>'status' THEN type WHEN text='cancelled' THEN 'cancelled' ELSE 'stopped' END FROM events WHERE run_id=?1 AND id>?2 AND (type IN ('turn.started','turn.completed','turn.failed','retry.scheduled') OR (type='status' AND text IN ('failed','cancelled','interrupted'))) ORDER BY id",
    )?;
    let history = statement
        .query_map(rusqlite::params![run_id, delivered], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let run = db.run(&run_id)?;

    // A failed turn is final only once Cairn stops working on its message: an automatic
    // retry, another account or a recovered controller continues it, and a later turn answers.
    // A scheduled retry says so until the run stops; otherwise the run still works on this
    // message.
    let current = run
        .as_ref()
        .is_some_and(|run| run["chatExecution"]["messageId"] == delivery.id);
    let active = run
        .as_ref()
        .and_then(crate::run_status::RunStatus::of)
        .is_some_and(crate::run_status::RunStatus::is_active);
    // Waiting for an account can last hours: once it lasts, the failure answers the person
    // meanwhile. A quick switch to another account, recovery and capacity waits continue the
    // message; a wait for the person to reconnect an account answers at once. These are the
    // waits clients show as account waits.
    let reason = run
        .as_ref()
        .map(|run| text(run, "accountWaitReason"))
        .unwrap_or_default();
    let account_wait = reason.starts_with("Usage exhausted.")
        || (reason.starts_with("Waiting for a ")
            && reason.contains(" account with available usage."));
    let since: Option<i64> = if account_wait {
        db.0.query_row(
            "SELECT created_at FROM events WHERE run_id=?1 AND id>?2 AND type='status' AND (text=?3 OR (?4 AND text LIKE 'Usage exhausted.%')) ORDER BY id DESC LIMIT 1",
            rusqlite::params![run_id, delivered, reason, reason.starts_with("Usage exhausted.")], |row| row.get(0),
        ).optional()?
    } else {
        None
    };
    let waiting_for_account = run
        .as_ref()
        .is_some_and(|run| !run["accountRequired"].is_null())
        || (account_wait && since.is_some_and(|since| now() - since >= ACCOUNT_WAIT_REPLY_MS));
    let turn_end = |kind: &str| matches!(kind, "turn.completed" | "turn.failed");
    let stopped = |kind: &str| match kind {
        "cancelled" => Some("cancelled"),
        "stopped" => Some("failed"),
        _ => None,
    };
    for (index, (end, kind)) in history.iter().enumerate() {
        // A turn Cairn stops reports no failure: the run's status ends this message.
        if let Some(status) = stopped(kind) {
            return Ok(Turn::Done {
                delivered,
                end: *end,
                run: run_id,
                status,
            });
        }
        if !turn_end(kind) {
            continue;
        }
        let failed = kind == "turn.failed";
        // An older adapter repeats the failure of the same turn before Cairn schedules its
        // retry. The retry continues this message until the run stops before another turn ends.
        let mut rest = history[index + 1..]
            .iter()
            .skip_while(|(_, next)| next == "turn.failed");
        let retried = rest
            .next()
            .is_some_and(|(_, next)| next == "retry.scheduled");
        let stop = retried
            .then(|| rest.find(|(_, next)| stopped(next).is_some() || turn_end(next)))
            .flatten()
            .and_then(|(stop, next)| stopped(next).map(|status| (*stop, status)));
        // The run stopped during the retried attempt: the message ends there, with what that
        // attempt said.
        if failed && let Some((stop, status)) = stop {
            return Ok(Turn::Done {
                delivered,
                end: stop,
                run: run_id,
                status,
            });
        }
        let later = history[index + 1..].iter().any(|(_, next)| turn_end(next));
        // While the run waits for an account on this message, its failure answers.
        let waiting = waiting_for_account && current && !later;
        let continued = failed && !waiting && (retried || (current && (later || active)));
        if !continued {
            return Ok(Turn::Done {
                delivered,
                end: *end,
                run: run_id,
                status: if failed { "failed" } else { "completed" },
            });
        }
    }

    match run.as_ref().and_then(|run| run["status"].as_str()) {
        Some("failed" | "interrupted") => Ok(Turn::Stopped { failed: true }),
        Some("cancelled") => Ok(Turn::Stopped { failed: false }),
        _ => Ok(Turn::Working {
            delivered,
            run: run_id,
        }),
    }
}

/// The agent's final answer for the admitted message, with deliverables published
/// during that turn. Never exports tools, reasoning or unrelated turns.
#[derive(Debug)]
pub struct Reply {
    pub text: String,
    pub status: &'static str,
    pub files: Vec<Value>,
}

pub async fn reply(
    s: &Service,
    expected: &Connection,
    delivery: &Delivery,
) -> Result<Option<Reply>> {
    ensure_owner(s, expected).await?;
    let expected = expected.clone();
    let delivery = delivery.clone();
    s.store.read(move |db| {
        let connection = authorize(db, &expected)?;
        match turn(db, &connection, &delivery)? {
            Turn::Waiting | Turn::Working { .. } => Ok(None),
            Turn::Stopped { failed: false } => Ok(Some(Reply { text: "Stopped. Write again to continue.".into(), status: "cancelled", files: Vec::new() })),
            Turn::Stopped { failed: true } => Ok(Some(Reply { text: "The agent could not finish this request. Review the conversation in Cairn.".into(), status: "failed", files: Vec::new() })),
            Turn::Done { delivered, end, run, status } => {
                // A retried turn answers with its last attempt, not with what a failed one said.
                let answered: i64 = db.0.query_row(
                    "SELECT COALESCE(MAX(id), ?2) FROM events WHERE run_id=?1 AND type='retry.scheduled' AND id>?2 AND id<?3",
                    rusqlite::params![run, delivered, end], |row| row.get(0),
                )?;
                let final_text: Option<String> = db.0.query_row(
                    "SELECT json_extract(payload,'$.item.text') FROM events WHERE run_id=?1 AND id>?2 AND id<?3 AND json_extract(payload,'$.item.type')='agent_message' ORDER BY id DESC LIMIT 1",
                    rusqlite::params![run, answered, end], |row| row.get(0),
                ).optional()?.flatten();
                let mut statement = db.0.prepare(
                    "SELECT payload FROM events WHERE run_id=?1 AND type='artifact' AND id>?2 AND id<?3 ORDER BY id LIMIT 10",
                )?;
                let files = statement
                    .query_map(rusqlite::params![run, delivered, end], |row| row.get::<_, String>(0))?
                    .filter_map(|payload| payload.ok().and_then(|payload| serde_json::from_str::<Value>(&payload).ok()))
                    .map(|artifact| json!({
                        "id": artifact["id"],
                        "name": artifact["name"],
                        "title": artifact["title"],
                        "mediaType": artifact["mediaType"],
                        "size": artifact["size"],
                    }))
                    .collect();
                let text = final_text.filter(|value| !value.is_empty()).unwrap_or_else(|| {
                    match status {
                        "cancelled" => "Stopped. Write again to continue.",
                        "failed" => "The agent could not finish this request. Review the conversation in Cairn.",
                        _ => "The agent finished without a text reply. Open the conversation in Cairn.",
                    }.into()
                });
                Ok(Some(Reply { text, status, files }))
            }
        }
    }).await
}

/// What the agent is doing for this message right now, if it is still working.
pub async fn progress(
    s: &Service,
    expected: &Connection,
    delivery: &Delivery,
) -> Result<Option<Value>> {
    let expected = expected.clone();
    let delivery = delivery.clone();
    s.store
        .read(move |db| {
            let connection = authorize(db, &expected)?;
            let (delivered, run) = match turn(db, &connection, &delivery)? {
                Turn::Waiting => return Ok(Some(json!({ "state": "queued" }))),
                Turn::Working { delivered, run } => (delivered, run),
                _ => return Ok(None),
            };
            let latest: Option<String> = db.0.query_row(
                "SELECT payload FROM events WHERE run_id=?1 AND id>?2 AND type IN ('item.started','item.completed') ORDER BY id DESC LIMIT 1",
                rusqlite::params![run, delivered], |row| row.get(0),
            ).optional()?;
            let item = latest.and_then(|payload| serde_json::from_str::<Value>(&payload).ok()).unwrap_or(Value::Null);
            Ok(Some(json!({ "state": "working", "step": step(&item["item"]) })))
        })
        .await
}

/// A short, non-sensitive description of the current step. Never includes output.
fn step(item: &Value) -> String {
    match item["type"].as_str() {
        Some("command_execution") => "Running a command".into(),
        Some("file_change") => "Editing files".into(),
        Some("web_search") => "Searching the web".into(),
        Some("mcp_tool_call" | "collab_tool_call") => "Using a tool".into(),
        Some("todo_list") => "Planning".into(),
        Some("agent_message") => "Writing the answer".into(),
        _ => "Thinking".into(),
    }
}

/// Questions the agent is waiting on in this conversation.
pub async fn questions(
    s: &Service,
    expected: &Connection,
    delivery: &Delivery,
) -> Result<Vec<Value>> {
    let expected = expected.clone();
    let delivery = delivery.clone();
    s.store
        .read(move |db| {
            let connection = authorize(db, &expected)?;
            let Turn::Working { run, .. } = turn(db, &connection, &delivery)? else {
                return Ok(Vec::new());
            };
            let execution = db.run(&run)?.unwrap_or(Value::Null);
            if execution["chatExecution"]["messageId"] != delivery.id {
                return Ok(Vec::new());
            }
            Ok(db
                .questions(&delivery.chat_id)?
                .into_iter()
                .filter(|question| {
                    question.status == cairn_contracts::QuestionStatus::Pending
                        && question.run_id == run
                })
                .filter_map(|question| {
                    match db.kv(&format!(
                        "plugin-question-seen:{}:{}",
                        connection.id, question.id
                    )) {
                        Ok(None) => Some(Ok(question)),
                        Ok(Some(_)) => None,
                        Err(error) => Some(Err(error)),
                    }
                })
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .map(|question| {
                    json!({
                        "id": question.id,
                        "blocking": question.blocking,
                        "fields": question.fields,
                    })
                })
                .collect())
        })
        .await
}

/// Expiring a reply leaves the conversation's queued input intact.
pub(super) async fn finish_expired(s: &Service, id: &str, cutoff: i64) -> Result<bool> {
    let id = id.to_owned();
    s.store
        .transaction(move |db| {
            let Some(delivery) = db.plugin_delivery(&id)? else {
                return Ok(true);
            };
            if delivery.created_at >= cutoff {
                return Ok(false);
            }
            db.remove_plugin_delivery(&id)?;
            db.finish_plugin_activity(&id, cairn_contracts::PluginActivityStatus::Failed)?;
            Ok(true)
        })
        .await
}

/// Removes a delivery and records how its exchange ended.
pub async fn finish(s: &Service, delivery: &Delivery, status: &'static str) -> Result<()> {
    let id = delivery.id.clone();
    s.store
        .transaction(move |db| {
            db.remove_plugin_delivery(&id)?;
            db.finish_plugin_activity(
                &id,
                match status {
                    "replied" => cairn_contracts::PluginActivityStatus::Replied,
                    "stopped" => cairn_contracts::PluginActivityStatus::Stopped,
                    _ => cairn_contracts::PluginActivityStatus::Failed,
                },
            )?;
            Ok(())
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_fixture::DbRunFixture;
    use crate::run_status::RunStatus;
    use crate::{common::attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};

    async fn plugin_queue_fixture(service: &Service) -> (Context, Value) {
        let mut connection = Connection::draft(&id(), "fixture", json!({}), Vec::new());
        let settings = serde_json::from_value(json!({
            "name": "Fixture agent", "provider": "codex",
            "access": cairn_contracts::AccessPolicy::default(),
            "exclusiveNodes": [], "plugins": [],
        }))
        .unwrap();
        let agent = crate::agents::new_agent(settings, None);
        connection.name = "Fixture connection".into();
        connection.agent_id = agent.id.to_string();
        connection.granted_access = Some(agent.settings.access.clone());
        connection.enabled = true;
        connection.revision = id();
        connection.user_ids = vec!["fixture-person".into()];
        connection.max_messages_per_hour = 16;
        let saved = connection.clone();
        service
            .store
            .transaction(move |db| {
                db.save_agent(&agent)?;
                db.save_plugin_version("fixture", "1.0.0", &"0".repeat(64))?;
                db.save_plugin_instance(&saved)
            })
            .await
            .unwrap();
        let context = Context {
            management: None,
            package_digest: None,
            link: None,
            draft: None,
            manifest: serde_json::from_value(json!({
                "id": "fixture", "name": "Fixture", "version": "1.0.0", "apiVersion": 2,
                "capabilities": ["conversations.submit"],
            }))
            .unwrap(),
            event: json!({
                "name": "message", "authorId": "fixture-person", "revision": connection.revision,
                "payload": { "id": "first", "author": { "name": "Fixture person" } },
            }),
            connection,
        };
        let args = json!({ "thread": "fixture-thread", "text": "A fixture message" });
        (context, args)
    }

    #[derive(PartialEq, Eq)]
    enum InventoryTiming {
        TimeoutObserved,
        TimeoutMissed,
        WithdrawnBeforeTimeout,
        HumanInputAfterMissedTimeout,
        HumanReleaseBeforeFirstSettlement,
        LegacyInventory,
        InventoryPredatesStorageLoss,
        ConflictingRetainedOwner,
        TimelyResolutionPredatesStorageLoss,
        PluginReplayAfterMissedTimeout,
        RetirementAfterMissedTimeout,
        ResolvedBeforeTimeout,
        RetirementAfterTimelyResolution,
        SchedulerAfterSettlement,
        SchedulerExplicitlyPaused,
        SchedulerWithExpiredInventory,
        SchedulerWithRequiredWorkspace,
        SchedulerRequiredWorkspaceAfterEmptyInventory,
        SchedulerInputAfterEmptyInventory,
        SchedulerEmptyInventoryInvalidatedDuringLaunch,
        SchedulerEmptyInventoryInvalidatedBeforeSelection,
        SchedulerResumeAfterExpiredInventory,
        SchedulerOlderInputWithEmptyInventory,
    }

    #[tokio::test]
    async fn later_plugin_input_preserves_an_expired_inventory_pause() {
        assert_inventory_wait(InventoryTiming::TimeoutObserved).await;
    }

    #[tokio::test]
    async fn late_inventory_cannot_release_a_wait_when_the_scheduler_missed_the_deadline() {
        assert_inventory_wait(InventoryTiming::TimeoutMissed).await;
    }

    #[tokio::test]
    async fn a_withdrawn_plugin_message_does_not_expire_the_next_inventory_wait() {
        assert_inventory_wait(InventoryTiming::WithdrawnBeforeTimeout).await;
    }

    #[tokio::test]
    async fn human_input_preserves_a_missed_plugin_inventory_timeout() {
        assert_inventory_wait(InventoryTiming::HumanInputAfterMissedTimeout).await;
    }

    #[tokio::test]
    async fn human_queue_input_waits_for_a_verified_session_after_settlement() {
        assert_inventory_wait(InventoryTiming::HumanReleaseBeforeFirstSettlement).await;
    }

    #[tokio::test]
    async fn a_legacy_stamped_report_cannot_release_an_inventory_wait() {
        assert_inventory_wait(InventoryTiming::LegacyInventory).await;
    }

    #[tokio::test]
    async fn a_newer_missing_journal_observation_keeps_inventory_pending() {
        assert_inventory_wait(InventoryTiming::InventoryPredatesStorageLoss).await;
    }

    #[tokio::test]
    async fn conflicting_retained_owner_keeps_queued_input_waiting() {
        assert_inventory_wait(InventoryTiming::ConflictingRetainedOwner).await;
    }

    #[tokio::test]
    async fn newer_missing_journal_evidence_invalidates_a_timely_inventory_resolution() {
        assert_inventory_wait(InventoryTiming::TimelyResolutionPredatesStorageLoss).await;
    }

    #[tokio::test]
    async fn timely_inventory_allows_prepared_input_to_launch_after_the_deadline() {
        assert_inventory_wait(InventoryTiming::ResolvedBeforeTimeout).await;
    }

    #[tokio::test]
    async fn retirement_preserves_a_missed_plugin_inventory_timeout() {
        assert_inventory_wait(InventoryTiming::RetirementAfterMissedTimeout).await;
    }

    #[tokio::test]
    async fn missed_plugin_inventory_timeout_blocks_replay_of_the_held_turn() {
        assert_inventory_wait(InventoryTiming::PluginReplayAfterMissedTimeout).await;
    }

    #[tokio::test]
    async fn retirement_allows_input_with_a_timely_inventory_result() {
        assert_inventory_wait(InventoryTiming::RetirementAfterTimelyResolution).await;
    }

    #[tokio::test]
    async fn scheduler_accepts_timely_inventory_after_settling_the_failed_turn() {
        assert_inventory_wait(InventoryTiming::SchedulerAfterSettlement).await;
    }

    #[tokio::test]
    async fn scheduler_preserves_explicit_and_expired_inventory_pauses() {
        assert_inventory_wait(InventoryTiming::SchedulerExplicitlyPaused).await;
        assert_inventory_wait(InventoryTiming::SchedulerWithExpiredInventory).await;
    }

    #[tokio::test]
    async fn scheduler_holds_input_when_the_required_workspace_is_absent() {
        assert_inventory_wait(InventoryTiming::SchedulerWithRequiredWorkspace).await;
    }

    #[tokio::test]
    async fn scheduler_keeps_a_refused_required_workspace_held_after_the_empty_scan() {
        assert_inventory_wait(InventoryTiming::SchedulerRequiredWorkspaceAfterEmptyInventory).await;
    }

    #[tokio::test]
    async fn scheduler_accepts_plugin_input_submitted_after_the_empty_scan() {
        assert_inventory_wait(InventoryTiming::SchedulerInputAfterEmptyInventory).await;
    }

    #[tokio::test]
    async fn renewed_inventory_applies_to_the_earliest_eligible_input() {
        use cairn_contracts::MessageStatus;

        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (mut context, args) = plugin_queue_fixture(&service).await;
        let original = submit(&service, &context, &args).await.unwrap();
        let chat = text(&original, "chatId").to_owned();
        let initial = text(&original, "messageId").to_owned();
        let (run, node) = (id(), id());
        let report_empty = |db: &Db<'_>, node: &mut Value, boot_ms| -> Result<()> {
            crate::nodes::disk_capacity::report(
                db,
                node,
                &json!({
                    "protocol": 1, "capturedAt": now(),
                    "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                    "stamp": {"bootId": "fixture", "bootMs": boot_ms},
                    "retainedWorkspaceAttempts": {},
                }),
            )?;
            db.put_node_fixture(node)?;
            Ok(())
        };
        service
            .store
            .transaction({
                let (chat, run, node) = (chat.clone(), run.clone(), node.clone());
                move |db| {
                    let mut runner = json!({
                        "id": node, "runtimeId": crate::nodes::component_runtime(),
                        "capabilities": {"backend": "native"},
                    });
                    db.put_node_fixture(&runner)?;
                    let finished_at = now() - 120_000;
                    db.add_run_fixture(
                        &json!({
                            "id": run, "taskId": chat, "status": "failed", "trigger": "chat",
                            "finishedAt": finished_at, "executionBackend": "native", "nodeId": node,
                            "error": crate::coding_agent::SAVED_CODEX_SESSION_UNAVAILABLE,
                            "snapshot": {"agent": {"provider": "codex"}},
                            "chatExecution": {"messageId": initial},
                        }),
                        None,
                    )?;
                    db.save_checkpoint_boundary(
                        &run,
                        &json!({
                            "launched": true, "launchedTurn": initial, "workspaceInitialized": true,
                        }),
                    )?;
                    let mut conversation = db.conversation_boundary(&chat)?.unwrap();
                    conversation["runId"] = json!(run);
                    db.save_conversation_boundary(&conversation)?;
                    let mut first = db.conversation_message(&chat, &initial)?.unwrap();
                    first.status = MessageStatus::Delivered;
                    db.save_message(&first)?;
                    db.set(&format!("turn-settled:{run}"), &json!(finished_at), None)?;
                    db.set(
                        &format!("turn-retained-inbox-cleanup:{run}"),
                        &json!({
                            "finishedAt": finished_at, "messageId": initial, "cleared": true,
                        }),
                        None,
                    )?;
                    report_empty(db, &mut runner, 1)
                }
            })
            .await
            .unwrap();

        context.event["payload"]["id"] = json!("older-input-with-empty-inventory");
        let older = submit(&service, &context, &args).await.unwrap();
        let older = text(&older, "messageId").to_owned();
        service
            .store
            .transaction({
                let (chat, node, older) = (chat.clone(), node.clone(), older.clone());
                move |db| {
                    assert!(
                        db.kv(&format!("plugin-retained-inventory:{chat}"))?
                            .is_none()
                    );
                    db.0.execute(
                        "UPDATE chat_messages SET created_at=created_at-1000 WHERE id=? AND chat_id=?",
                        rusqlite::params![older, chat],
                    )?;
                    let mut runner = db.node_boundary(&node)?.unwrap();
                    runner["diskCapacity"] = Value::Null;
                    db.put_node_fixture(&runner)?;
                    Ok(())
                }
            })
            .await
            .unwrap();

        context.event["payload"]["id"] = json!("newer-input-while-inventory-unverified");
        let newer = submit(&service, &context, &args).await.unwrap();
        let newer = text(&newer, "messageId").to_owned();
        service
            .store
            .transaction({
                let (chat, node, newer) = (chat.clone(), node.clone(), newer.clone());
                move |db| {
                    let wait = db
                        .kv(&format!("plugin-retained-inventory:{chat}"))?
                        .unwrap();
                    assert_eq!(wait["messageIds"], json!([newer]));
                    assert!(wait["deadlineAt"].as_i64().unwrap() > now());
                    let mut runner = db.node_boundary(&node)?.unwrap();
                    report_empty(db, &mut runner, 2)
                }
            })
            .await
            .unwrap();

        tokio::fs::create_dir_all(&service.config.home)
            .await
            .unwrap();
        service
            .chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        service
            .store
            .read(move |db| {
                let resumed = db.run(&run)?.unwrap();
                assert_eq!(resumed["status"], RunStatus::Queued);
                assert_eq!(resumed["chatExecution"]["messageId"], older);
                let saved = crate::worker::checkpoint::RunCheckpoint::load_in(db, &run)?.unwrap();
                assert!(
                    !saved.launched(),
                    "the oldest eligible input needs a new session"
                );
                assert_eq!(saved.workspace_initialized, Some(false));
                assert!(resumed["chatExecution"]["context"].is_string());
                assert_eq!(
                    db.conversation_message(&chat, &newer)?.unwrap().status,
                    MessageStatus::Queued
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn launch_rechecks_the_empty_inventory_that_selected_a_new_plugin_message() {
        assert_inventory_wait(InventoryTiming::SchedulerEmptyInventoryInvalidatedDuringLaunch)
            .await;
    }

    #[tokio::test]
    async fn scheduler_holds_input_when_inventory_is_invalidated_before_selection() {
        assert_inventory_wait(InventoryTiming::SchedulerEmptyInventoryInvalidatedBeforeSelection)
            .await;
    }

    #[tokio::test]
    async fn scheduler_rechecks_empty_inventory_after_an_explicit_resume() {
        assert_inventory_wait(InventoryTiming::SchedulerResumeAfterExpiredInventory).await;
    }

    #[tokio::test]
    async fn scheduler_holds_input_written_before_the_failed_turn_finished() {
        assert_inventory_wait(InventoryTiming::SchedulerOlderInputWithEmptyInventory).await;
    }

    #[tokio::test]
    async fn plugin_retry_holds_when_the_required_native_workspace_is_absent() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (mut context, args) = plugin_queue_fixture(&service).await;
        let first = submit(&service, &context, &args).await.unwrap();
        let chat = text(&first, "chatId").to_owned();
        let initial = text(&first, "messageId").to_owned();
        let (run, node, source, refused) = (id(), id(), id(), id());
        service.store.transaction({
            let (chat, initial, run) = (chat.clone(), initial.clone(), run.clone());
            let source = source.clone();
            move |db| {
                db.put_node_fixture(&json!({
                    "id": node, "runtimeId": crate::nodes::component_runtime(),
                    "capabilities": { "backend": "native" },
                }))?;
                let failure_time = now() - 120_000;
                db.add_run_fixture(&json!({
                    "id": run, "taskId": chat, "status": "failed", "trigger": "chat",
                    "startedAt": failure_time - 1_000, "finishedAt": failure_time,
                    "executionBackend": "native", "nodeId": node,
                    "error": "The original native workspace generation has changed.",
                    "snapshot": {"agent": {"provider": "codex"}},
                    "chatExecution": {"messageId": initial},
                }), None)?;
                db.save_checkpoint_boundary(&run, &json!({
                    "runnerId": refused, "launched": true, "launchedTurn": initial,
                    "startRejected": true, "retainedWorkspaceRefused": true,
                    "requiredNativeWorkspaceNode": node, "requiredNativeWorkspaceAttempt": source,
                    "confirmedRetainedStartup": { "attemptId": id(), "messageId": initial, "workspaceAttempt": source },
                }))?;
                db.0.execute(
                    "UPDATE chat_messages SET created_at=? WHERE id=? AND chat_id=?",
                    rusqlite::params![failure_time - 2_000, initial, chat],
                )?;
                let queued = db.conversation_message(&chat, &initial)?.unwrap();
                let digest = crate::conversation_writers::entry_digest(&queued)?;
                db.update_run_boundary(&run, &json!({ "chatMessageDigest": digest }))?;
                let mut row = db.conversation_boundary(&chat)?.unwrap();
                row["runId"] = json!(run);
                db.save_conversation_boundary(&row)?;
                let mut node = db.node_boundary(&node)?.unwrap();
                crate::nodes::disk_capacity::report(db, &mut node, &json!({
                    "protocol": 1, "capturedAt": now(),
                    "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                    "stamp": {"bootId": "fixture", "bootMs": 5},
                    "retainedWorkspaceAttempts": {},
                }))?;
                db.put_node_fixture(&node)?;
                let ended = db.run(&run)?.unwrap();
                assert!(crate::nodes::disk_capacity::retained_inventory_resolution(db, &node, &ended)?.is_some());
                assert!(crate::chats::turn_held(db, &chat, &ended)?);
                assert!(crate::worker::control::has_saved_work_resume(db, &ended, &db.run_state(&run)?.unwrap())?);
                Ok(())
            }
        }).await.unwrap();
        context.event["payload"]["id"] = json!("follow-up-after-absent-workspace");
        let next = submit(&service, &context, &args).await.unwrap();
        assert_eq!(next["chatId"], chat);
        service
            .store
            .read(move |db| {
                assert_eq!(db.run_state(&run)?.unwrap().status, RunStatus::Failed);
                let checkpoint =
                    crate::worker::checkpoint::RunCheckpoint::load_in(db, &run)?.unwrap();
                assert_eq!(checkpoint.required_native_workspace_attempt, Some(source));
                assert!(db.conversation(&chat)?.unwrap().paused);
                assert_eq!(
                    db.conversation_message(&chat, &initial)?.unwrap().status,
                    cairn_contracts::MessageStatus::Queued
                );
                assert_eq!(
                    db.conversation_message(&chat, text(&next, "messageId"))?
                        .unwrap()
                        .status,
                    cairn_contracts::MessageStatus::Queued
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn preadmitted_plugin_followup_waits_through_guarded_recovery() {
        for (status, failed, startup_failed) in [
            (RunStatus::Cancelled, false, false),
            (RunStatus::Interrupted, true, false),
            (RunStatus::Failed, true, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let service = Service::new(crate::common::config(root.path()))
                .await
                .unwrap();
            let (mut context, args) = plugin_queue_fixture(&service).await;
            let first = submit(&service, &context, &args).await.unwrap();
            let chat = text(&first, "chatId").to_owned();
            let initial = text(&first, "messageId").to_owned();
            let (run, node, source, guarded) = (id(), id(), id(), id());
            service.store.transaction({
                let (chat, initial, run) = (chat.clone(), initial.clone(), run.clone());
                move |db| {
                    db.put_node_fixture(&json!({
                        "id": node, "runtimeId": crate::nodes::component_runtime(),
                        "capabilities": {"backend": "native"},
                    }))?;
                    db.add_run_fixture(&json!({
                        "id": run, "taskId": chat, "status": "running", "trigger": "chat",
                        "startedAt": now() - 150_000, "executionBackend": "native", "nodeId": node,
                        "snapshot": {"agent": {"provider": "codex"}},
                        "chatExecution": {"messageId": initial},
                    }), None)?;
                    db.save_checkpoint_boundary(&run, &json!({
                        "runnerId": guarded, "launched": true, "launchedTurn": initial,
                        "startRejected": false, "retainedNativeStartAttempt": guarded,
                        "requiredNativeWorkspaceNode": node, "requiredNativeWorkspaceAttempt": source,
                    }))?;
                    let mut row = db.conversation_boundary(&chat)?.unwrap();
                    row["runId"] = json!(run);
                    db.save_conversation_boundary(&row)?;
                    Ok(())
                }
            }).await.unwrap();
            context.event["payload"]["id"] = json!("follow-up-admitted-during-guarded-turn");
            let next = submit(&service, &context, &args).await.unwrap();
            assert_eq!(next["chatId"], chat);
            let next = text(&next, "messageId").to_owned();
            service.store.transaction(move |db| {
                let ended = now() - 120_000;
                db.0.execute(
                    "UPDATE chat_messages SET created_at=? WHERE id=? AND chat_id=?",
                    rusqlite::params![ended - 1_000, next, chat],
                )?;
                db.change_run(&run, crate::runs::RunChanges {
                    status: Some(status), finished_at: Some(Some(ended)),
                    ..Default::default()
                })?;
                crate::chats::pause_in(db, &chat, true)?;
                if startup_failed {
                    let mut checkpoint = db.checkpoint_boundary(&run)?.unwrap();
                    checkpoint["confirmedRetainedStartup"] = json!({
                        "attemptId": checkpoint["runnerId"],
                        "messageId": initial,
                        "workspaceAttempt": checkpoint["requiredNativeWorkspaceAttempt"],
                    });
                    db.save_checkpoint_boundary(&run, &checkpoint)?;
                    let original = db.conversation_message(&chat, &initial)?.unwrap();
                    let digest = crate::conversation_writers::entry_digest(&original)?;
                    db.update_run_boundary(&run, &json!({ "chatMessageDigest": digest }))?;
                }
                let stopped = db.run(&run)?.unwrap();
                if startup_failed {
                    assert!(matches!(held_turn(db, &chat, &stopped)?, HeldTurn::Replay));
                } else {
                    assert!(crate::conversation_lifecycle::guarded_codex_restart_pending(
                        db, &db.conversation(&chat)?.unwrap(), Some(&stopped),
                    )?);
                }
                assert!(db.kv(&format!("plugin-retained-inventory:{chat}"))?.is_none());
                let earlier = db.plugin_delivery(&initial)?.unwrap();
                assert!(matches!(turn(db, &context.connection, &earlier)?, Turn::Stopped { failed: actual } if actual == failed));
                let pending = db.plugin_delivery(&next)?.unwrap();
                assert!(matches!(turn(db, &context.connection, &pending)?, Turn::Waiting));
                assert!(delivery_message_pending(db, &pending)?);
                Ok(())
            }).await.unwrap();
        }
    }

    async fn assert_inventory_wait(timing: InventoryTiming) {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (mut context, args) = plugin_queue_fixture(&service).await;
        let first = submit(&service, &context, &args).await.unwrap();
        let chat = text(&first, "chatId").to_owned();
        let initial = text(&first, "messageId").to_owned();
        let replay_after_timeout = timing == InventoryTiming::PluginReplayAfterMissedTimeout;
        let explicitly_paused = timing == InventoryTiming::SchedulerExplicitlyPaused;
        let scheduler_expired = timing == InventoryTiming::SchedulerWithExpiredInventory;
        let workspace_refused =
            timing == InventoryTiming::SchedulerRequiredWorkspaceAfterEmptyInventory;
        let required_workspace =
            timing == InventoryTiming::SchedulerWithRequiredWorkspace || workspace_refused;
        let older_input = timing == InventoryTiming::SchedulerOlderInputWithEmptyInventory;
        let invalidated_during_launch =
            timing == InventoryTiming::SchedulerEmptyInventoryInvalidatedDuringLaunch;
        let invalidated_before_selection =
            timing == InventoryTiming::SchedulerEmptyInventoryInvalidatedBeforeSelection;
        let submitted_after_scan = timing == InventoryTiming::SchedulerInputAfterEmptyInventory
            || older_input
            || workspace_refused
            || invalidated_during_launch
            || invalidated_before_selection;
        let scheduler_resume = timing == InventoryTiming::SchedulerResumeAfterExpiredInventory;
        let human_release_before_settlement =
            timing == InventoryTiming::HumanReleaseBeforeFirstSettlement;
        let scheduler_settlement = timing == InventoryTiming::SchedulerAfterSettlement
            || human_release_before_settlement
            || explicitly_paused
            || scheduler_expired
            || required_workspace
            || submitted_after_scan
            || scheduler_resume;
        let earlier = if timing == InventoryTiming::RetirementAfterMissedTimeout {
            context.event["payload"]["id"] = json!("before-the-turn-failed");
            let queued = submit(&service, &context, &args).await.unwrap();
            Some(text(&queued, "messageId").to_owned())
        } else if replay_after_timeout {
            Some(initial.clone())
        } else {
            None
        };
        let (run, node) = (id(), id());
        service
            .store
            .transaction({
                let (chat, run, node) = (chat.clone(), run.clone(), node.clone());
                move |db| {
                    db.put_node_fixture(&json!({
                        "id": node, "runtimeId": crate::nodes::component_runtime(),
                        "capabilities": {"backend": "native"},
                    }))?;
                    db.add_run_fixture(
                        &json!({
                            "id": run, "taskId": chat, "status": "failed", "trigger": "chat",
                            "finishedAt": now() - 120_000, "executionBackend": "native", "nodeId": node,
                            "error": if workspace_refused {
                                "The original native workspace generation has changed."
                            } else {
                                crate::coding_agent::SAVED_CODEX_SESSION_UNAVAILABLE
                            },
                            "snapshot": {"agent": {"provider": "codex"}},
                            "chatExecution": {"messageId": initial},
                        }),
                        None,
                    )?;
                    if scheduler_settlement {
                        let mut checkpoint = json!({
                            "launched": true, "launchedTurn": initial, "startRejected": false,
                            "workspaceInitialized": true,
                        });
                        if required_workspace {
                            checkpoint["requiredNativeWorkspaceNode"] = json!(node);
                            checkpoint["requiredNativeWorkspaceAttempt"] = json!(id());
                        }
                        if workspace_refused {
                            checkpoint["startRejected"] = true.into();
                            checkpoint["retainedWorkspaceRefused"] = true.into();
                        }
                        db.save_checkpoint_boundary(&run, &checkpoint)?;
                    }
                    let mut row = db.conversation_boundary(&chat)?.unwrap();
                    row["runId"] = json!(run);
                    db.save_conversation_boundary(&row)?;
                    let mut message = db.conversation_message(&chat, &initial)?.unwrap();
                    message.status = if replay_after_timeout {
                        cairn_contracts::MessageStatus::Sending
                    } else {
                        cairn_contracts::MessageStatus::Delivered
                    };
                    db.save_message(&message)?;
                    if invalidated_before_selection {
                        let stopped = db.run(&run)?.unwrap();
                        db.set(&format!("turn-settled:{run}"), &stopped["finishedAt"], None)?;
                        db.set(&format!("turn-retained-inbox-cleanup:{run}"), &json!({
                            "finishedAt": stopped["finishedAt"], "messageId": initial, "cleared": true,
                        }), None)?;
                    }
                    if submitted_after_scan {
                        let mut node = db.node_boundary(&node)?.unwrap();
                        let report = json!({
                            "protocol": 1, "capturedAt": now(),
                            "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                            "stamp": {"bootId": "fixture", "bootMs": 1},
                            "retainedWorkspaceAttempts": {},
                        });
                        crate::nodes::disk_capacity::report(db, &mut node, &report)?;
                        db.put_node_fixture(&node)?;
                    }
                    Ok(())
                }
            })
            .await
            .unwrap();

        context.event["payload"]["id"] = json!("while-inventory-unavailable");
        let older = submit(&service, &context, &args).await.unwrap();
        let older = text(&older, "messageId").to_owned();
        if timing == InventoryTiming::WithdrawnBeforeTimeout {
            let key = format!("plugin-retained-inventory:{chat}");
            // Withdrawal happens while the original inventory request is still open.
            assert_eq!(
                service.chat_edit(&chat, &older, None).await.unwrap()["deleted"],
                true
            );
            service
                .store
                .transaction({
                    let (chat, key) = (chat.clone(), key.clone());
                    move |db| {
                        let mut wait = db.kv(&key)?.unwrap();
                        assert!(wait["deadlineAt"].as_i64().unwrap() > now());
                        wait["deadlineAt"] = json!(now() - 1_000);
                        db.set(&key, &wait, None)?;
                        assert!(!db.conversation(&chat)?.unwrap().paused);
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                        Ok(())
                    }
                })
                .await
                .unwrap();
            context.event["payload"]["id"] = json!("after-withdrawn-wait-expired");
            let next = submit(&service, &context, &args).await.unwrap();
            assert_eq!(next["chatId"], chat);
            service
                .store
                .read(move |db| {
                    assert!(!db.conversation(&chat)?.unwrap().paused);
                    let wait = db.kv(&key)?.unwrap();
                    assert!(wait["deadlineAt"].as_i64().unwrap() > now());
                    assert_eq!(wait["messageIds"], json!([next["messageId"]]));
                    Ok(())
                })
                .await
                .unwrap();
            return;
        }
        let queue_head = earlier.unwrap_or_else(|| older.clone());
        let active = std::collections::HashSet::new();
        if human_release_before_settlement {
            service
                .store
                .transaction({
                    let (chat, run) = (chat.clone(), run.clone());
                    move |db| {
                        assert!(db.kv(&format!("turn-settled:{run}"))?.is_none());
                        assert!(
                            db.kv(&format!("plugin-retained-inventory:{chat}"))?
                                .is_some()
                        );
                        let stopped = db.run(&run)?.unwrap();
                        assert!(!crate::chats::turn_held(db, &chat, &stopped)?);
                        let human = crate::chats::send_as_in(
                            db,
                            &chat,
                            json!({ "id": id(), "text": "Continue from here" }),
                            &crate::native::policy::Origin::Human("fixture-account".into()),
                        )?;
                        assert_eq!(human["status"], "queued");
                        assert!(
                            db.kv(&format!("plugin-retained-inventory:{chat}"))?
                                .is_none()
                        );
                        assert_eq!(
                            db.retained_plugin_offer_pause(&chat, &stopped)?,
                            Some(false)
                        );
                        assert!(!db.conversation(&chat)?.unwrap().paused);
                        Ok(())
                    }
                })
                .await
                .unwrap();
            tokio::fs::create_dir_all(&service.config.home)
                .await
                .unwrap();
            service.chat_tick(&active).await.unwrap();
            let preparation = service.worker.run_preparation_lock(&run).await;
            drop(preparation.lock().await);
            service.chat_tick(&active).await.unwrap();
            service
                .store
                .transaction(move |db| {
                    let stopped = db.run(&run)?.unwrap();
                    assert_eq!(stopped["status"], RunStatus::Failed);
                    assert_eq!(
                        db.kv(&format!("turn-settled:{run}"))?.as_ref(),
                        Some(&stopped["finishedAt"]),
                    );
                    assert!(!db.conversation(&chat)?.unwrap().paused);
                    assert_eq!(
                        db.conversation_message(&chat, &older)?.unwrap().status,
                        cairn_contracts::MessageStatus::Queued,
                    );
                    assert!(crate::chats::next_queued(db, &chat)?.is_none());

                    let mut node = db.node_boundary(&node)?.unwrap();
                    let attempt = id();
                    db.put_attempt_fixture(&json!({
                        "id": attempt, "runId": run, "nodeId": node["id"],
                        "released": true, "diskMaterialized": true, "createdAt": 1,
                        "releasedAt": 2,
                    }))?;
                    crate::nodes::disk_capacity::report(
                        db,
                        &mut node,
                        &json!({
                            "protocol": 1, "capturedAt": now(),
                            "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                            "stamp": {"bootId": "fixture", "bootMs": 1},
                            "retainedWorkspaceAttempts": { (&run): attempt },
                        }),
                    )?;
                    db.put_node_fixture(&node)?;
                    assert!(crate::chats::next_queued(db, &chat)?.is_none());
                    assert!(db.conversation(&chat)?.unwrap().paused);
                    let restart = crate::conversation_lifecycle::request_new_session(db, &chat)?;
                    assert_eq!(restart["sessionRestartRequested"], true);
                    let saved = db.run(&run)?.unwrap();
                    assert_eq!(saved["freshSessionWorkspaceAttempt"], attempt);
                    assert_eq!(
                        db.conversation_message(&chat, &older)?.unwrap().status,
                        cairn_contracts::MessageStatus::Queued,
                    );
                    Ok(())
                })
                .await
                .unwrap();
            return;
        }
        if submitted_after_scan {
            let key = format!("plugin-retained-inventory:{chat}");
            service
                .store
                .read(move |db| {
                    assert!(db.kv(&key)?.is_none());
                    Ok(())
                })
                .await
                .unwrap();
        }
        if invalidated_before_selection {
            service
                .store
                .transaction({
                    let (chat, older, run, node) =
                        (chat.clone(), older.clone(), run.clone(), node.clone());
                    move |db| {
                        let observed_at = now();
                        db.update_run_boundary(&run, &json!({ "storage": {
                        "availability": "unavailable", "availabilityObservedAt": observed_at,
                    }}))?;
                        db.set(
                            &crate::nodes::storage::missing_native_journal_key(&run),
                            &json!({
                                "nodeId": node, "observedAt": observed_at,
                                "stamp": { "bootId": "fixture", "bootMs": 2 },
                            }),
                            None,
                        )?;
                        db.0.execute_batch("SAVEPOINT direct_person_input")?;
                        let mut plugin_message = db.conversation_message(&chat, &older)?.unwrap();
                        plugin_message.status = cairn_contracts::MessageStatus::Delivered;
                        db.save_message(&plugin_message)?;
                        let person = crate::chats::send_as_in(
                            db,
                            &chat,
                            json!({ "id": id(), "text": "Continue from here" }),
                            &crate::native::policy::Origin::Human("fixture-account".to_owned()),
                        )?;
                        assert!(
                            db.kv(&format!("plugin-retained-inventory:{chat}"))?
                                .is_none()
                        );
                        let stopped = db.run(&run)?.unwrap();
                        assert!(db.retained_plugin_offer_pause(&chat, &stopped)?.is_none());
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                        let wait = db
                            .kv(&format!("plugin-retained-inventory:{chat}"))?
                            .unwrap();
                        assert_eq!(wait["messageIds"], json!([person["id"]]));
                        db.0.execute_batch(
                            "ROLLBACK TO direct_person_input; RELEASE direct_person_input",
                        )?;
                        Ok(())
                    }
                })
                .await
                .unwrap();
            tokio::fs::create_dir_all(&service.config.home)
                .await
                .unwrap();
            service.chat_tick(&active).await.unwrap();
            service
                .store
                .transaction(move |db| {
                    assert_eq!(db.run_state(&run)?.unwrap().status, RunStatus::Failed);
                    assert!(crate::chats::next_queued(db, &chat)?.is_none());
                    let key = format!("plugin-retained-inventory:{chat}");
                    assert_eq!(db.kv(&key)?.unwrap()["messageIds"], json!([&older]));
                    crate::chats::pause_in(db, &chat, false)?;
                    assert!(crate::chats::next_queued(db, &chat)?.is_none());
                    assert_eq!(db.kv(&key)?.unwrap()["messageIds"], json!([&older]));
                    Ok(())
                })
                .await
                .unwrap();
            return;
        }
        if older_input {
            service
                .store
                .transaction({
                    let (chat, older, run) = (chat.clone(), older.clone(), run.clone());
                    move |db| {
                        let finished_at = db.run(&run)?.unwrap()["finishedAt"].as_i64().unwrap();
                        db.change_run(
                            &run,
                            crate::runs::RunChanges {
                                cancel_requested_at: Some(Some(finished_at - 400)),
                                ..Default::default()
                            },
                        )?;
                        assert_eq!(
                            db.0.execute(
                                "UPDATE chat_messages SET created_at=? WHERE id=? AND chat_id=?",
                                rusqlite::params![finished_at - 200, older, chat],
                            )?,
                            1
                        );
                        Ok(())
                    }
                })
                .await
                .unwrap();
        }
        if scheduler_settlement {
            tokio::fs::create_dir_all(&service.config.home)
                .await
                .unwrap();
            if explicitly_paused {
                service.chat_pause(&chat, true).await.unwrap();
            }
            service.chat_tick(&active).await.unwrap();
            let inbox_cleanup = service.worker.run_preparation_lock(&run).await;
            drop(inbox_cleanup.lock().await);
            if scheduler_resume {
                let key = format!("plugin-retained-inventory:{chat}");
                service
                    .store
                    .transaction(move |db| {
                        let mut wait = db.kv(&key)?.unwrap();
                        wait["deadlineAt"] = json!(now() - 1_000);
                        db.set(&key, &wait, None)
                    })
                    .await
                    .unwrap();
                service.chat_tick(&active).await.unwrap();
            }
        }
        let timely = matches!(
            timing,
            InventoryTiming::ResolvedBeforeTimeout
                | InventoryTiming::RetirementAfterTimelyResolution
                | InventoryTiming::LegacyInventory
                | InventoryTiming::InventoryPredatesStorageLoss
                | InventoryTiming::ConflictingRetainedOwner
                | InventoryTiming::TimelyResolutionPredatesStorageLoss
                | InventoryTiming::SchedulerAfterSettlement
                | InventoryTiming::SchedulerExplicitlyPaused
                | InventoryTiming::SchedulerWithExpiredInventory
                | InventoryTiming::SchedulerWithRequiredWorkspace
                | InventoryTiming::SchedulerRequiredWorkspaceAfterEmptyInventory
                | InventoryTiming::SchedulerInputAfterEmptyInventory
                | InventoryTiming::SchedulerEmptyInventoryInvalidatedDuringLaunch
                | InventoryTiming::SchedulerResumeAfterExpiredInventory
                | InventoryTiming::SchedulerOlderInputWithEmptyInventory
        );
        service
            .store
            .transaction({
                let (chat, older, run) = (chat.clone(), older.clone(), run.clone());
                move |db| {
                    let key = format!("plugin-retained-inventory:{chat}");
                    let expire_wait = |db: &Db<'_>| -> Result<()> {
                        let mut wait = db.kv(&key)?.unwrap();
                        wait["deadlineAt"] = json!(now() - 1_000);
                        db.set(&key, &wait, None)
                    };
                    if timing == InventoryTiming::RetirementAfterMissedTimeout {
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                    }
                    if !timely || scheduler_expired {
                        expire_wait(db)?;
                    }
                    let scheduler_observed_timeout = timing == InventoryTiming::TimeoutObserved;
                    if scheduler_observed_timeout {
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                    }
                    assert_eq!(
                        db.conversation(&chat)?.unwrap().paused,
                        scheduler_observed_timeout || explicitly_paused || scheduler_resume || older_input,
                    );
                    let retire = |db: &Db<'_>| -> Result<()> {
                        let expiration = crate::environment_expiration::Expiration::new(
                            cairn_contracts::EnvironmentExpirationCause::Inactivity,
                        );
                        assert!(!crate::environment_expiration::request_in(
                            db,
                            &run,
                            &expiration,
                            false
                        )?);
                        Ok(())
                    };
                    if timing == InventoryTiming::RetirementAfterMissedTimeout {
                        retire(db)?;
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                        assert!(db.conversation(&chat)?.unwrap().paused);
                        assert_eq!(db.run(&run)?.unwrap()["retiredRestartPaused"], true);
                        assert!(db.kv(&key)?.is_none());
                        return Ok(());
                    }

                    let mut node = db.node_boundary(&node)?.unwrap();
                    let mut report = json!({
                        "protocol": 1, "capturedAt": now(),
                        "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                        "stamp": {"bootId": "fixture", "bootMs": if submitted_after_scan { 2 } else { 1 }},
                    });
                    let mut run = db.run(&run)?.unwrap();
                    let conversation = db.conversation(&chat)?.unwrap();
                    let record_missing = |run: &Value, node: &Value, observed_at: i64, boot_ms| {
                        let run_id = text(run, "id");
                        db.update_run_boundary(run_id, &json!({ "storage": {
                            "availability": "unavailable", "availabilityObservedAt": observed_at,
                        }}))?;
                        db.set(
                            &crate::nodes::storage::missing_native_journal_key(run_id),
                            &json!({
                                "nodeId": node["id"], "observedAt": observed_at,
                                "stamp": { "bootId": "fixture", "bootMs": boot_ms },
                            }),
                            None,
                        )
                    };
                    if invalidated_during_launch {
                        assert_eq!(crate::chats::next_queued(db, &chat)?.unwrap()["id"], older);
                        record_missing(&run, &node, now(), 2)?;
                        let admission = crate::conversation_lifecycle::queued_plugin_inventory_admission(
                            db,
                            &conversation,
                            &older,
                            true,
                        )?;
                        assert!(matches!(
                            admission,
                            crate::conversation_lifecycle::QueuedPluginInventory::Hold,
                        ));
                        assert!(db.kv(&key)?.is_some());
                        return Ok(());
                    }
                    if timing == InventoryTiming::LegacyInventory {
                        crate::nodes::disk_capacity::report(db, &mut node, &report)?;
                        db.put_node_fixture(&node)?;
                        assert!(
                            crate::conversation_lifecycle::retained_session_verification_pending(
                                db,
                                &conversation,
                                &run,
                            )?
                        );
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                        assert!(!db.conversation(&chat)?.unwrap().paused);
                        report["stamp"]["bootMs"] = 2.into();
                    }
                    if timing == InventoryTiming::InventoryPredatesStorageLoss {
                        let run_id = text(&run, "id").to_owned();
                        let attempt = id();
                        db.put_attempt_fixture(&json!({
                            "id": attempt, "runId": run_id, "nodeId": node["id"],
                            "released": true, "diskMaterialized": true, "createdAt": 1,
                            "releasedAt": 2,
                        }))?;
                        report["capturedAt"] = json!(now() - 1_000);
                        report["retainedWorkspaceAttempts"] = json!({ (&run_id): attempt });
                        crate::nodes::disk_capacity::report(db, &mut node, &report)?;
                        db.put_node_fixture(&node)?;
                        assert!(crate::conversation_lifecycle::has_retained_session_restart(
                            db,
                            &conversation,
                            Some(&run),
                        )?);
                        record_missing(&run, &node, now() - 1_500, 2)?;
                        run = db.run(&run_id)?.unwrap();
                        assert!(
                            !crate::conversation_lifecycle::has_retained_session_restart(
                                db,
                                &conversation,
                                Some(&run),
                            )?
                        );
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                        report["stamp"]["bootMs"] = 3.into();
                        report["capturedAt"] = json!(now());
                    }
                    if timing == InventoryTiming::ConflictingRetainedOwner {
                        let run_id = text(&run, "id");
                        let reported = id();
                        let newer = id();
                        for (attempt, created_at) in [(&reported, 1), (&newer, 3)] {
                            db.put_attempt_fixture(&json!({
                                "id": attempt, "runId": run_id, "nodeId": node["id"],
                                "released": true, "diskMaterialized": true, "createdAt": created_at,
                                "releasedAt": created_at + 1,
                            }))?;
                        }
                        report["retainedWorkspaceAttempts"] = json!({ (run_id): reported });
                        crate::nodes::disk_capacity::report(db, &mut node, &report)?;
                        db.put_node_fixture(&node)?;
                        assert!(
                            !crate::conversation_lifecycle::has_retained_session_restart(
                                db,
                                &conversation,
                                Some(&run),
                            )?
                        );
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                        assert!(!db.conversation(&chat)?.unwrap().paused);
                        report["stamp"]["bootMs"] = 2.into();
                    }
                    report["retainedWorkspaceAttempts"] = json!({});
                    if timing == InventoryTiming::TimelyResolutionPredatesStorageLoss {
                        report["capturedAt"] = json!(now() - 4_000);
                    }
                    crate::nodes::disk_capacity::report(db, &mut node, &report)?;
                    db.put_node_fixture(&node)?;
                    assert!(
                        !crate::conversation_lifecycle::retained_session_verification_pending(
                            db,
                            &conversation,
                            &run
                        )?
                    );
                    if scheduler_settlement {
                        assert!(crate::chats::settled(db, &run)?);
                        assert_eq!(
                            db.run_state(text(&run, "id"))?.unwrap().status,
                            RunStatus::Failed
                        );
                        return Ok(());
                    }
                    if replay_after_timeout {
                        assert!(crate::chats::turn_held(db, &chat, &run)?);
                        assert!(held_turn(db, &chat, &run)? == HeldTurn::Pause);
                        return Ok(());
                    }
                    assert!(!crate::chats::turn_held(db, &chat, &run)?);
                    if timing == InventoryTiming::HumanInputAfterMissedTimeout {
                        let human = crate::chats::send_as_in(
                            db,
                            &chat,
                            json!({ "id": id(), "text": "Continue from here" }),
                            &crate::native::policy::Origin::Human("fixture-account".into()),
                        )?;
                        assert_eq!(human["status"], "queued");
                        assert!(db.conversation(&chat)?.unwrap().paused);
                    }
                    if timely {
                        assert_eq!(crate::chats::next_queued(db, &chat)?.unwrap()["id"], older);
                        if timing == InventoryTiming::TimelyResolutionPredatesStorageLoss {
                            record_missing(&run, &node, now() - 6_000, 2)?;
                            expire_wait(db)?;
                            report["capturedAt"] = json!(now());
                            report["stamp"]["bootMs"] = 3.into();
                            crate::nodes::disk_capacity::report(db, &mut node, &report)?;
                            db.put_node_fixture(&node)?;
                            assert!(crate::chats::next_queued(db, &chat)?.is_none());
                            assert!(db.conversation(&chat)?.unwrap().paused);
                            return Ok(());
                        }
                        if timing == InventoryTiming::ResolvedBeforeTimeout {
                            record_missing(
                                &run,
                                &node,
                                report["capturedAt"].as_i64().unwrap() - 1_000,
                                0,
                            )?;
                        }
                        expire_wait(db)?;
                        if timing == InventoryTiming::RetirementAfterTimelyResolution {
                            retire(db)?;
                            assert!(!db.conversation(&chat)?.unwrap().paused);
                            assert_ne!(
                                db.run(text(&run, "id"))?.unwrap()["retiredRestartPaused"],
                                true
                            );
                            assert_eq!(crate::chats::next_queued(db, &chat)?.unwrap()["id"], older);
                            return Ok(());
                        }
                        assert!(!matches!(
                            crate::conversation_lifecycle::queued_plugin_inventory_admission(
                                db,
                                &conversation,
                                &older,
                                true,
                            )?,
                            crate::conversation_lifecycle::QueuedPluginInventory::Hold,
                        ));
                        assert!(db.kv(&key)?.is_none());
                    } else {
                        assert!(crate::chats::next_queued(db, &chat)?.is_none());
                        assert!(db.conversation(&chat)?.unwrap().paused);
                    }
                    Ok(())
                }
            })
            .await
            .unwrap();

        if invalidated_during_launch {
            return;
        }

        if scheduler_settlement {
            if scheduler_resume || older_input {
                service.chat_pause(&chat, false).await.unwrap();
                service.chat_tick(&active).await.unwrap();
            }
            service.chat_tick(&active).await.unwrap();
            service
                .store
                .read(move |db| {
                    let run = db.run(&run)?.unwrap();
                    if explicitly_paused || scheduler_expired || required_workspace {
                        assert_eq!(run["status"], RunStatus::Failed);
                        assert!(db.conversation(&chat)?.unwrap().paused);
                        if required_workspace {
                            let checkpoint = crate::worker::checkpoint::RunCheckpoint::load_in(
                                db,
                                text(&run, "id"),
                            )?
                            .unwrap();
                            assert_eq!(
                                checkpoint.required_native_workspace_node.as_deref(),
                                run["nodeId"].as_str()
                            );
                            assert!(checkpoint.required_native_workspace_attempt.is_some());
                        }
                        return Ok(());
                    }
                    assert_eq!(run["status"], RunStatus::Queued);
                    assert_eq!(run["chatExecution"]["messageId"], older);
                    assert!(!db.conversation(&chat)?.unwrap().paused);
                    let checkpoint =
                        crate::worker::checkpoint::RunCheckpoint::load_in(db, text(&run, "id"))?
                            .unwrap();
                    assert!(
                        !checkpoint.launched(),
                        "new input needs a fresh provider launch"
                    );
                    assert_eq!(checkpoint.workspace_initialized, Some(false));
                    assert!(run["chatExecution"]["context"].is_string());
                    assert!(
                        db.kv(&format!("plugin-retained-inventory:{chat}"))?
                            .is_none()
                    );
                    Ok(())
                })
                .await
                .unwrap();
            return;
        }
        if timely {
            return;
        }
        context.event["payload"]["id"] = json!("after-inventory-timeout");
        let later = submit(&service, &context, &args).await.unwrap();
        assert_eq!(later["chatId"], chat);
        service
            .store
            .transaction(move |db| {
                assert!(db.conversation(&chat)?.unwrap().paused);
                assert!(crate::chats::next_queued(db, &chat)?.is_none());
                crate::chats::pause_in(db, &chat, false)?;
                assert_eq!(
                    crate::chats::next_queued(db, &chat)?.unwrap()["id"],
                    queue_head
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn stale_plugin_replay_keeps_the_current_held_turn_paused() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (mut context, args) = plugin_queue_fixture(&service).await;
        let first = submit(&service, &context, &args).await.unwrap();
        let chat = text(&first, "chatId").to_owned();
        let first = text(&first, "messageId").to_owned();
        let (old, current) = (id(), id());
        service
            .store
            .transaction({
                let (chat, old, current) = (chat.clone(), old.clone(), current.clone());
                let agent = context.connection.agent_id.clone();
                move |db| {
                    let agent = db.agent_snapshot(&agent)?.unwrap();
                    let mut row = db.conversation_boundary(&chat)?.unwrap();
                    for run in [&old, &current] {
                        db.add_run_fixture(
                            &json!({
                                "id": run, "taskId": chat, "trigger": "chat", "status": "failed",
                                "executionBackend": "firecracker", "finishedAt": now(),
                                "nativeProvenanceUnknown": row["nativeProvenanceUnknown"],
                                "nativePrincipals": row["nativePrincipals"],
                                "snapshot": {"agent": agent}, "chatExecution": {"messageId": first},
                            }),
                            None,
                        )?;
                        assert!(held_turn(db, &chat, &db.run(run)?.unwrap())? == HeldTurn::Replay);
                    }
                    row["runId"] = json!(old);
                    row["paused"] = true.into();
                    db.save_conversation_boundary(&row)?;
                    Ok(())
                }
            })
            .await
            .unwrap();

        let preparation = service.worker.run_preparation_lock(&old).await;
        let locked = preparation.clone().lock_owned().await;
        let references = std::sync::Arc::strong_count(&preparation);
        context.event["payload"]["id"] = json!("stale-replay-submission");
        let submitting = tokio::spawn({
            let service = service.clone();
            async move { submit(&service, &context, &args).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            // Wait until submission has chosen the original turn and is blocked on its lock.
            while std::sync::Arc::strong_count(&preparation) == references {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        service
            .store
            .transaction({
                let (chat, current) = (chat.clone(), current.clone());
                move |db| {
                    let mut row = db.conversation_boundary(&chat)?.unwrap();
                    row["runId"] = json!(current);
                    db.save_conversation_boundary(&row)?;
                    Ok(())
                }
            })
            .await
            .unwrap();
        drop(locked);

        let receipt = submitting.await.unwrap().unwrap();
        assert_eq!(receipt["chatId"], chat);
        let message = text(&receipt, "messageId").to_owned();
        service
            .store
            .read(move |db| {
                let conversation = db.conversation(&chat)?.unwrap();
                assert_eq!(conversation.run_id.as_deref(), Some(current.as_str()));
                assert!(conversation.paused);
                assert_eq!(db.run(&old)?.unwrap()["status"], "failed");
                assert_eq!(db.run(&current)?.unwrap()["status"], "failed");
                assert_eq!(
                    db.conversation_message(&chat, &message)?.unwrap().status,
                    cairn_contracts::MessageStatus::Queued,
                );
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn plugin_messages_respect_a_restart_or_retirement_pause() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (mut context, args) = plugin_queue_fixture(&service).await;
        let first = submit(&service, &context, &args).await.unwrap();
        let chat_id = text(&first, "chatId").to_owned();
        let run_id = id();
        let node_id = id();
        let (chat, run) = (chat_id.clone(), run_id.clone());
        service
            .store
            .transaction(move |db| {
                let mut node = json!({
                    "id": node_id, "runtimeId": crate::nodes::component_runtime(),
                    "capabilities": { "backend": "native" },
                });
                db.put_node_fixture(&node)?;
                crate::nodes::disk_capacity::report(
                    db,
                    &mut node,
                    &json!({
                        "protocol": 1, "capturedAt": now(),
                        "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                        "stamp": { "bootId": "fixture", "bootMs": 0 },
                        "retainedWorkspaceAttempts": {},
                    }),
                )?;
                db.put_node_fixture(&node)?;
                db.add_run_fixture(
                    &json!({
                        "id": run, "taskId": chat, "status": "failed", "trigger": "chat",
                        "nodeId": node_id, "executionBackend": "native",
                        "snapshot": {"agent": {"provider": "codex"}},
                        "createdAt": 1, "finishedAt": 1,
                    }),
                    None,
                )?;
                let mut row = db.conversation_boundary(&chat)?.unwrap();
                row["runId"] = json!(run);
                db.save_conversation_boundary(&row)?;
                Ok(())
            })
            .await
            .unwrap();
        for (event_id, restart, environment, retired_pause, stays_paused) in [
            ("ordinary-expired", false, Some("expired"), false, false),
            ("restart", true, None, false, true),
            ("retired-restart", false, Some("expired"), true, true),
            ("ordinary", false, None, false, false),
        ] {
            let chat = chat_id.clone();
            let run = run_id.clone();
            service
                .store
                .transaction(move |db| {
                    let mut row = db.conversation_boundary(&chat)?.unwrap();
                    row["paused"] = json!(true);
                    row["sessionRestartRequested"] = json!(restart);
                    row["environmentState"] = json!(environment);
                    db.save_conversation_boundary(&row)?;
                    db.update_run_boundary(
                        &run,
                        &json!({ "retiredRestartPaused": retired_pause }),
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            // A stale caller may have already decided to replay before this pause.
            let replay = service
                .store
                .read({
                    let chat = chat_id.clone();
                    move |db| require_plugin_replay(db, &chat)
                })
                .await;
            if restart || environment.is_some() {
                assert_eq!(
                    replay.unwrap_err().code.as_deref(),
                    Some(REPLAY_NOT_APPLICABLE)
                );
            } else {
                replay.unwrap();
            }
            context.event["payload"]["id"] = json!(event_id);
            let receipt = submit(&service, &context, &args).await.unwrap();
            assert_eq!(receipt["chatId"], chat_id);
            let chat = service.conversation_boundary(&chat_id).await.unwrap();
            assert_eq!(chat["paused"], stays_paused);
            let message = text(&receipt, "messageId").to_owned();
            let saved_message = message.clone();
            let connection = context.connection.clone();
            let run = run_id.clone();
            service
                .store
                .transaction(move |db| {
                    let delivery = db.plugin_delivery(&message)?.unwrap();
                    assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                    if event_id == "ordinary" {
                        let mut row = db.conversation_boundary(&delivery.chat_id)?.unwrap();
                        row["paused"] = true.into();
                        let mut row = db.save_conversation_boundary(&row)?;
                        assert!(matches!(
                            turn(db, &connection, &delivery)?,
                            Turn::Stopped { failed: true }
                        ));
                        row["paused"] = false.into();
                        db.save_conversation_boundary(&row)?;
                        db.update_run_boundary(
                            &run,
                            &json!({ "chatExecution": { "messageId": message } }),
                        )?;
                        assert!(matches!(
                            turn(db, &connection, &delivery)?,
                            Turn::Stopped { failed: true }
                        ));
                        db.change_run(
                            &run,
                            crate::runs::RunChanges {
                                error: Some(Some(
                                    crate::coding_agent::SAVED_CODEX_SESSION_UNAVAILABLE.to_owned(),
                                )),
                                ..Default::default()
                            },
                        )?;
                        assert!(matches!(
                            turn(db, &connection, &delivery)?,
                            Turn::Stopped { failed: true }
                        ));
                        db.change_run(&run, crate::runs::RunChanges {
                            finished_at: Some(Some(now())),
                            ..Default::default()
                        })?;
                        assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                        db.change_run(&run, crate::runs::RunChanges {
                            finished_at: Some(Some(1)),
                            ..Default::default()
                        })?;
                        let run_state = db.run(&run)?.unwrap();
                        let node_id = text(&run_state, "nodeId");
                        let attempt_id = id();
                        db.put_attempt_fixture(&json!({
                            "id": attempt_id, "runId": run, "nodeId": node_id,
                            "released": true, "diskMaterialized": true, "createdAt": 1,
                            "releasedAt": 2,
                        }))?;
                        let mut node = db.node_boundary(node_id)?.unwrap();
                        crate::nodes::disk_capacity::report(db, &mut node, &json!({
                            "protocol": 1, "capturedAt": now(),
                            "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                            "stamp": { "bootId": "fixture", "bootMs": 1 },
                            "retainedBytes": { (&run): 4096 },
                            "retainedQuota": {
                                (&run): { "attemptId": attempt_id, "bytes": 4096, "inodes": 8, "initialized": true },
                            },
                            "retainedWorkspaceAttempts": { (&run): attempt_id },
                        }))?;
                        db.put_node_fixture(&node)?;
                        assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                        let mut row = db.conversation_boundary(&delivery.chat_id)?.unwrap();
                        row["paused"] = true.into();
                        db.save_conversation_boundary(&row)?;
                        db.update_run_boundary(
                            &run,
                            &json!({ "chatExecution": { "messageId": "previous" } }),
                        )?;
                        assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                    }
                    Ok(())
                })
                .await
                .unwrap();
            let cutoff = now() + 60_000;
            assert!(
                finish_expired(&service, &saved_message, cutoff)
                    .await
                    .unwrap()
            );
            if stays_paused {
                let chat = chat_id.clone();
                service
                    .store
                    .read(move |db| {
                        assert!(db.conversation(&chat)?.unwrap().paused);
                        assert!(db.plugin_delivery(&saved_message)?.is_none());
                        assert_eq!(
                            db.conversation_message(&chat, &saved_message)?
                                .unwrap()
                                .status,
                            cairn_contracts::MessageStatus::Queued
                        );
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
        }
        let held_message = text(&first, "messageId").to_owned();
        let (run, message) = (run_id.clone(), held_message.clone());
        service
            .store
            .transaction(move |db| {
                db.update_run_boundary(&run, &json!({"chatExecution": {"messageId": message}}))?;
                crate::worker::checkpoint::RunCheckpoint {
                    launched: Some(true),
                    launched_turn: Some(message),
                    ..Default::default()
                }
                .store_in(db, &run)
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("before-restart-confirmation");
        let before = submit(&service, &context, &args).await.unwrap();
        assert_eq!(before["chatId"], chat_id);
        let before_message = text(&before, "messageId").to_owned();

        let (retained_run, retained_message) = (run_id.clone(), before_message.clone());
        let connection = context.connection.clone();
        let verified_node = service
            .store
            .transaction(move |db| {
                let run = db.run(&retained_run)?.unwrap();
                let delivery = db.plugin_delivery(&retained_message)?.unwrap();
                let chat = db.conversation(&delivery.chat_id)?.unwrap();
                assert!(chat.paused);
                assert_eq!(db.retained_plugin_offer_pause(&chat.id, &run)?, Some(true));
                let mut stale = db.node_boundary(text(&run, "nodeId"))?.unwrap();
                let verified = stale.clone();
                stale["diskCapacity"]["capturedAt"] = 0.into();
                db.put_node_fixture(&stale)?;
                assert!(
                    !crate::conversation_lifecycle::has_retained_session_restart(
                        db,
                        &chat,
                        Some(&run)
                    )?
                );
                assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                db.0.execute(
                    "UPDATE plugin_deliveries SET created_at=0 WHERE id=?",
                    [&retained_message],
                )?;
                Ok(verified)
            })
            .await
            .unwrap();
        let overdue_cutoff = now() - 86_400_000;
        assert!(!finish_expired(&service, &before_message, 0).await.unwrap());
        let (retained_run, retained_message) = (run_id.clone(), before_message.clone());
        service
            .store
            .transaction(move |db| {
                db.put_node_fixture(&verified_node)?;
                let run = db.run(&retained_run)?.unwrap();
                let delivery = db.plugin_delivery(&retained_message)?.unwrap();
                let chat = db.conversation(&delivery.chat_id)?.unwrap();
                assert!(crate::conversation_lifecycle::has_retained_session_restart(
                    db,
                    &chat,
                    Some(&run)
                )?);
                db.set(
                    &format!("turn-settled:{retained_run}"),
                    &run["finishedAt"],
                    None,
                )?;
                assert!(!crate::conversation_lifecycle::can_request_new_session(
                    db,
                    &chat,
                    Some(&run)
                )?);
                crate::chats::settle_unconfirmed_retained_input(db, &chat.id, &run)?;
                assert!(crate::conversation_lifecycle::can_request_new_session(
                    db,
                    &chat,
                    Some(&run)
                )?);
                // Input admitted before failure can be held without a plugin offer row.
                let queued = db
                    .conversation_message(&chat.id, &retained_message)?
                    .unwrap();
                let set_created_at = |created_at| {
                    db.0.execute(
                        "UPDATE chat_messages SET created_at=? WHERE chat_id=? AND id=?",
                        rusqlite::params![created_at, chat.id, retained_message],
                    )
                };
                set_created_at(run["finishedAt"].as_i64().unwrap())?;
                db.clear_retained_plugin_offer(&chat.id)?;
                assert!(crate::chats::turn_held(db, &chat.id, &run)?);
                assert!(held_turn(db, &chat.id, &run)? == HeldTurn::VerifiedOffer);
                assert_eq!(
                    crate::chats::pause_in(db, &chat.id, false)?["paused"],
                    false
                );
                assert_eq!(db.retained_plugin_offer_pause(&chat.id, &run)?, Some(false));
                assert!(held_turn(db, &chat.id, &run)? == HeldTurn::None);
                set_created_at(queued.created_at)?;
                assert_eq!(
                    db.plugin_delivery(&retained_message)?.unwrap().created_at,
                    0
                );
                Ok(())
            })
            .await
            .unwrap();
        assert!(
            finish_expired(&service, &before_message, overdue_cutoff)
                .await
                .unwrap()
        );

        let (chat, run, message) = (chat_id.clone(), run_id.clone(), held_message.clone());
        service
            .store
            .transaction(move |db| {
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        error: Some(None),
                        ..Default::default()
                    },
                )?;
                let mut row = db.conversation_boundary(&chat)?.unwrap();
                row["paused"] = true.into();
                db.save_conversation_boundary(&row)?;
                db.update_run_boundary(&run, &json!({"chatExecution": {"messageId": message}}))?;
                // Model a subsequent guarded launch with queued input.
                db.0.execute(
                    "UPDATE chat_messages SET status='queued' WHERE chat_id=? AND id=?",
                    rusqlite::params![chat, message],
                )?;
                crate::worker::checkpoint::RunCheckpoint {
                    launched: Some(true),
                    launched_turn: Some(message),
                    required_native_workspace_node: Some(id()),
                    required_native_workspace_attempt: Some(id()),
                    ..Default::default()
                }
                .store_in(db, &run)
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("after-unsaved-retained-launch");
        let followup = submit(&service, &context, &args).await.unwrap();
        let followup_message = text(&followup, "messageId").to_owned();
        let overdue = followup_message.clone();
        let queue_chat = chat_id.clone();
        let uncertain_message = held_message.clone();
        let connection = context.connection.clone();
        service
            .store
            .read(move |db| {
                assert!(db.conversation(&chat_id)?.unwrap().paused);
                assert!(db.plugin_delivery(&before_message)?.is_none());
                let delivery = db.plugin_delivery(&followup_message)?.unwrap();
                assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                let messages = db.conversation_messages(&chat_id)?;
                for id in [held_message, before_message, followup_message] {
                    assert!(messages.iter().any(|message| {
                        message.id == id && message.status == cairn_contracts::MessageStatus::Queued
                    }));
                }
                Ok(())
            })
            .await
            .unwrap();
        assert!(
            !finish_expired(&service, &overdue, overdue_cutoff)
                .await
                .unwrap()
        );

        let (chat, followup, prior_run) = (queue_chat.clone(), overdue.clone(), run_id.clone());
        let connection = context.connection.clone();
        service
            .store
            .transaction(move |db| {
                crate::chats::edit(db, &chat, &uncertain_message, None)?;
                let run = db.run(&prior_run)?.unwrap();
                assert!(crate::chats::skips_replay(db, &chat, &run)?);
                let delivery = db.plugin_delivery(&followup)?.unwrap();
                assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                db.0.execute(
                    "UPDATE plugin_deliveries SET created_at=0 WHERE id=?",
                    [&followup],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let (chat, followup) = (queue_chat.clone(), overdue.clone());
        service
            .store
            .transaction(move |db| {
                let chat = crate::chats::pause_in(db, &chat, false)?;
                assert_eq!(chat["paused"], false);
                assert_eq!(db.plugin_delivery(&followup)?.unwrap().created_at, 0);
                Ok(())
            })
            .await
            .unwrap();
        assert!(
            finish_expired(&service, &overdue, overdue_cutoff)
                .await
                .unwrap()
        );

        let (chat, run) = (queue_chat.clone(), run_id.clone());
        service
            .store
            .transaction(move |db| {
                db.0.execute(
                    "UPDATE chat_messages SET status='delivered' WHERE chat_id=? AND status='queued'",
                    [&chat],
                )?;
                crate::worker::checkpoint::RunCheckpoint::default().store_in(db, &run)?;
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        error: Some(Some(
                            crate::coding_agent::SAVED_CODEX_SESSION_UNAVAILABLE.to_owned(),
                        )),
                        finished_at: Some(Some(now())),
                        ..Default::default()
                    },
                )?;
                let run = db.run(&run)?.unwrap();
                let mut node = db.node_boundary(text(&run, "nodeId"))?.unwrap();
                crate::nodes::disk_capacity::report(db, &mut node, &json!({
                    "protocol": 1, "capturedAt": now(),
                    "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                    "stamp": { "bootId": "fixture", "bootMs": 2 },
                    "retainedWorkspaceAttempts": {},
                }))?;
                db.put_node_fixture(&node)?;
                let chat = db.conversation(&chat)?.unwrap();
                assert!(crate::conversation_lifecycle::retained_session_verification_pending(
                    db, &chat, &run
                )?);
                Ok(())
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("while-awaiting-retained-inventory");
        let receipt = submit(&service, &context, &args).await.unwrap();
        assert_eq!(receipt["chatId"], queue_chat);
        assert_eq!(
            service.conversation_boundary(&queue_chat).await.unwrap()["paused"],
            false
        );
        let message = text(&receipt, "messageId").to_owned();
        let paused_chat = queue_chat.clone();
        service
            .store
            .transaction(move |db| {
                db.put_message(&json!({
                    "id": "older-held-input", "chatId": paused_chat,
                    "createdAt": 1, "text": "Earlier input held behind a pause", "status": "queued",
                }))?;
                crate::chats::pause_in(db, &paused_chat, true)?;
                Ok(())
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("while-paused-and-awaiting-retained-inventory");
        let paused_receipt = submit(&service, &context, &args).await.unwrap();
        let paused_followup = text(&paused_receipt, "messageId").to_owned();
        let paused_chat = queue_chat.clone();
        service
            .store
            .transaction(move |db| {
                assert!(crate::chats::next_queued(db, &paused_chat)?.is_none());
                let mut row = db.conversation_boundary(&paused_chat)?.unwrap();
                assert_eq!(row["paused"], true);
                assert!(db.plugin_delivery(&paused_followup)?.is_some());
                db.0.execute(
                    "UPDATE chat_messages SET status='delivered' WHERE chat_id=? AND id IN (?, ?)",
                    rusqlite::params![paused_chat, "older-held-input", paused_followup],
                )?;
                row["paused"] = false.into();
                db.save_conversation_boundary(&row)?;
                Ok(())
            })
            .await
            .unwrap();
        let connection = context.connection.clone();
        let publish_inventory =
            |db: &Db<'_>, run_id: &str, stamp: u64, retained: bool| -> Result<()> {
                let run = db.run(run_id)?.unwrap();
                let attempt = db.run_attempts(run_id)?.pop().unwrap();
                let mut node = db.node_boundary(text(&run, "nodeId"))?.unwrap();
                node["runtimeId"] = crate::nodes::component_runtime().into();
                let workspaces = if retained {
                    json!({ (run_id): attempt.id })
                } else {
                    json!({})
                };
                crate::nodes::disk_capacity::report(
                    db,
                    &mut node,
                    &json!({
                        "protocol": 1, "capturedAt": now(),
                        "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                        "stamp": { "bootId": "fixture", "bootMs": stamp },
                        "retainedWorkspaceAttempts": workspaces,
                    }),
                )?;
                db.put_node_fixture(&node)?;
                Ok(())
            };
        service
            .store
            .transaction({
                let (queue_chat, run_id, message) =
                    (queue_chat.clone(), run_id.clone(), message.clone());
                move |db| {
                    assert!(crate::chats::next_queued(db, &queue_chat)?.is_none());
                    db.0.execute_batch("SAVEPOINT human_continuation")?;
                    let human = crate::chats::send_as_in(
                        db,
                        &queue_chat,
                        json!({ "id": id(), "text": "Continue from here" }),
                        &crate::native::policy::Origin::Human("fixture-account".into()),
                    )?;
                    assert_eq!(human["status"], "queued");
                    assert_eq!(
                        crate::chats::next_queued(db, &queue_chat)?
                            .expect("A person's new message authorizes ordinary continuation")["id"],
                        message
                    );
                    db.0.execute_batch(
                        "ROLLBACK TO human_continuation; RELEASE human_continuation",
                    )?;

                    db.0.execute_batch("SAVEPOINT without_reply")?;
                    db.remove_plugin_delivery(&message)?;
                    assert!(db.plugin_delivery(&message)?.is_none());
                    assert_eq!(
                        db.conversation_message(&queue_chat, &message)?
                            .unwrap()
                            .status,
                        cairn_contracts::MessageStatus::Queued
                    );
                    assert!(crate::chats::next_queued(db, &queue_chat)?.is_none());
                    assert!(!db.conversation(&queue_chat)?.unwrap().paused);
                    crate::chats::pause_in(db, &queue_chat, false)?;
                    assert_eq!(
                        crate::chats::next_queued(db, &queue_chat)?.unwrap()["id"],
                        message
                    );
                    db.0.execute_batch("ROLLBACK TO without_reply; RELEASE without_reply")?;

                    db.0.execute_batch("SAVEPOINT legacy_inventory")?;
                    let run = db.run(&run_id)?.unwrap();
                    let mut node = db.node_boundary(text(&run, "nodeId"))?.unwrap();
                    db.change_run(
                        &run_id,
                        crate::runs::RunChanges {
                            finished_at: Some(Some(now() - 120_000)),
                            ..Default::default()
                        },
                    )?;
                    let run = db.run(&run_id)?.unwrap();
                    crate::nodes::disk_capacity::report(
                        db,
                        &mut node,
                        &json!({
                            "protocol": 1, "capturedAt": now(),
                            "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                        }),
                    )?;
                    db.put_node_fixture(&node)?;
                    let key = format!("plugin-retained-inventory:{queue_chat}");
                    let mut wait = json!({
                        "runId": run_id, "finishedAt": run["finishedAt"], "messageIds": [message],
                        "deadlineAt": now() + 30_000,
                    });
                    db.set(&key, &wait, None)?;
                    let chat = db.conversation(&queue_chat)?.unwrap();
                    assert!(
                        crate::conversation_lifecycle::retained_session_verification_pending(
                            db, &chat, &run
                        )?
                    );
                    let delivery = db.plugin_delivery(&message)?.unwrap();
                    assert!(restart_holds_delivery(
                        db,
                        &serde_json::to_value(&chat)?,
                        Some(&run),
                        &message
                    )?);
                    assert!(crate::chats::next_queued(db, &queue_chat)?.is_none());
                    assert!(!db.conversation(&queue_chat)?.unwrap().paused);

                    wait["deadlineAt"] = (now() - 1).into();
                    db.set(&key, &wait, None)?;
                    assert!(
                        crate::conversation_lifecycle::record_queued_plugin_inventory_wait(
                            db,
                            &queue_chat,
                            &run,
                            &message,
                        )?
                    );
                    assert!(crate::chats::next_queued(db, &queue_chat)?.is_none());
                    let paused = db.conversation(&queue_chat)?.unwrap();
                    assert!(paused.paused);
                    assert_eq!(
                        db.conversation_message(&queue_chat, &message)?
                            .unwrap()
                            .status,
                        cairn_contracts::MessageStatus::Queued
                    );
                    assert!(!restart_holds_delivery(
                        db,
                        &serde_json::to_value(paused)?,
                        Some(&run),
                        &message
                    )?);
                    assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                    // A follow-up admitted before the failed turn has no explicit inventory record.
                    db.delete(&key)?;
                    assert!(!restart_holds_delivery(
                        db, &db.conversation_boundary(&queue_chat)?.unwrap(), Some(&run), &message,
                    )?);
                    assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));

                    db.set(&key, &wait, None)?;
                    let expiration = crate::environment_expiration::Expiration::new(
                        cairn_contracts::EnvironmentExpirationCause::Inactivity,
                    );
                    assert!(crate::environment_expiration::request_in(db, &run_id, &expiration, true)?);
                    let retired = db.run(&run_id)?.unwrap();
                    let chat = db.conversation_boundary(&queue_chat)?.unwrap();
                    assert_eq!(retired["retiredRestartPaused"], true);
                    assert_eq!(chat["paused"], true);
                    assert!(restart_holds_plugin_queue(db, &chat)?);
                    assert!(crate::chats::next_queued(db, &queue_chat)?.is_none());
                    db.0.execute_batch("ROLLBACK TO legacy_inventory; RELEASE legacy_inventory")?;

                    db.0.execute_batch("SAVEPOINT verified_inventory")?;
                    let run = db.run(&run_id)?.unwrap();
                    publish_inventory(db, &run_id, 3, true)?;
                    assert!(crate::chats::next_queued(db, &queue_chat)?.is_none());
                    assert!(db.conversation(&queue_chat)?.unwrap().paused);
                    assert_eq!(
                        db.retained_plugin_offer_pause(&queue_chat, &run)?,
                        Some(true)
                    );
                    crate::chats::pause_in(db, &queue_chat, false)?;
                    assert_eq!(
                        crate::chats::next_queued(db, &queue_chat)?.unwrap()["id"],
                        message
                    );
                    db.0.execute_batch(
                        "ROLLBACK TO verified_inventory; RELEASE verified_inventory",
                    )?;

                    let elapsed = now() - 60_000;
                    db.change_run(
                        &run_id,
                        crate::runs::RunChanges {
                            finished_at: Some(Some(elapsed)),
                            ..Default::default()
                        },
                    )?;
                    let run = db.run(&run_id)?.unwrap();
                    publish_inventory(db, &run_id, 3, false)?;
                    crate::conversation_lifecycle::record_queued_plugin_inventory_wait(
                        db,
                        &queue_chat,
                        &run,
                        &message,
                    )?;
                    let chat = db.conversation(&queue_chat)?.unwrap();
                    assert!(!chat.paused);
                    assert!(
                        !crate::conversation_lifecycle::retained_session_verification_pending(
                            db, &chat, &run
                        )?
                    );
                    let delivery = db.plugin_delivery(&message)?.unwrap();
                    assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                    assert_eq!(
                        crate::chats::next_queued(db, &queue_chat)?.unwrap()["id"],
                        message
                    );
                    Ok(())
                }
            })
            .await
            .unwrap();
        let pending_chat = queue_chat.clone();
        let retiring_run = run_id.clone();
        service
            .store
            .transaction(move |db| {
                publish_inventory(db, &run_id, 4, true)?;
                let run = db.run(&run_id)?.unwrap();
                let chat = db.conversation(&pending_chat)?.unwrap();
                assert!(crate::conversation_lifecycle::has_retained_session_restart(
                    db,
                    &chat,
                    Some(&run)
                )?);
                Ok(())
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("after-retained-inventory");
        let later = submit(&service, &context, &args).await.unwrap();
        assert_eq!(later["chatId"], queue_chat);
        let resumed_chat = queue_chat.clone();
        service
            .store
            .transaction(move |db| {
                assert!(db.conversation(&resumed_chat)?.unwrap().paused);
                crate::chats::pause_in(db, &resumed_chat, false)?;
                Ok(())
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("after-retained-resumption");
        let additional = submit(&service, &context, &args).await.unwrap();
        assert_eq!(additional["chatId"], queue_chat);
        let retiring_chat = queue_chat.clone();
        let oldest = message.clone();
        service
            .store
            .transaction(move |db| {
                assert!(!db.conversation(&queue_chat)?.unwrap().paused);
                assert_eq!(
                    crate::chats::next_queued(db, &queue_chat)?.unwrap()["id"],
                    message
                );
                Ok(())
            })
            .await
            .unwrap();

        service
            .store
            .transaction({
                let run = retiring_run.clone();
                move |db| {
                    db.change_run(
                        &run,
                        crate::runs::RunChanges {
                            finished_at: Some(Some(now())),
                            ..Default::default()
                        },
                    )?;
                    Ok(())
                }
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("before-unconfirmed-offer-retirement");
        let receipt = submit(&service, &context, &args).await.unwrap();
        let delivery_id = text(&receipt, "messageId").to_owned();
        let connection = context.connection.clone();
        service
            .store
            .transaction({
                let (chat, run, message) = (
                    retiring_chat.clone(),
                    retiring_run.clone(),
                    delivery_id.clone(),
                );
                move |db| {
                    let before = db.conversation(&chat)?.unwrap();
                    assert!(before.paused && !before.session_restart_requested);
                    let stopped = db.run(&run)?.unwrap();
                    assert_eq!(db.retained_plugin_offer_pause(&chat, &stopped)?, Some(true));
                    let expiration = crate::environment_expiration::Expiration::new(
                        cairn_contracts::EnvironmentExpirationCause::Inactivity,
                    );
                    assert!(!crate::environment_expiration::request_in(
                        db,
                        &run,
                        &expiration,
                        false
                    )?);
                    assert!(db.retired_restart_paused(&run)?);
                    let delivery = db.plugin_delivery(&message)?.unwrap();
                    assert!(matches!(turn(db, &connection, &delivery)?, Turn::Waiting));
                    db.0.execute(
                        "UPDATE plugin_deliveries SET created_at=0 WHERE id=?",
                        [&message],
                    )?;
                    Ok(())
                }
            })
            .await
            .unwrap();
        let cutoff = now() - 86_400_000;
        assert!(
            finish_expired(&service, &delivery_id, cutoff)
                .await
                .unwrap()
        );
        service
            .store
            .transaction({
                let message = delivery_id.clone();
                move |db| {
                    assert!(db.conversation(&retiring_chat)?.unwrap().paused);
                    assert!(db.plugin_delivery(&message)?.is_none());
                    assert_eq!(
                        db.conversation_message(&retiring_chat, &message)?
                            .unwrap()
                            .status,
                        cairn_contracts::MessageStatus::Queued
                    );
                    assert_eq!(
                        crate::chats::pause_in(db, &retiring_chat, false)?["paused"],
                        false
                    );
                    assert_eq!(
                        crate::chats::next_queued(db, &retiring_chat)?.unwrap()["id"],
                        oldest
                    );
                    assert!(db.plugin_delivery(&message)?.is_none());
                    Ok(())
                }
            })
            .await
            .unwrap();

        let args = json!({
            "thread": "unconfirmed-native-lookup",
            "text": "A later fixture message",
        });
        context.event["payload"]["id"] = json!("before-unconfirmed-native-lookup");
        let earlier = submit(&service, &context, &args).await.unwrap();
        let chat = text(&earlier, "chatId").to_owned();
        let earlier = text(&earlier, "messageId").to_owned();
        let (run, node, initial) = (id(), id(), id());
        service
            .store
            .transaction({
                let (chat, earlier) = (chat.clone(), earlier.clone());
                let agent = context.connection.agent_id.clone();
                move |db| {
                    let mut inventory = json!({
                        "id": node, "runtimeId": crate::nodes::component_runtime(),
                        "capabilities": {"backend": "native"},
                    });
                    db.put_node_fixture(&inventory)?;
                    crate::nodes::disk_capacity::report(
                        db,
                        &mut inventory,
                        &json!({
                            "protocol": 1, "capturedAt": now(),
                            "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                            "stamp": {"bootId": "fixture", "bootMs": 1},
                            "retainedWorkspaceAttempts": {},
                        }),
                    )?;
                    db.put_node_fixture(&inventory)?;
                    let agent = db.agent_snapshot(&agent)?.unwrap();
                    let run = db.add_run_fixture(
                        &json!({
                            "id": run, "taskId": chat, "trigger": "chat", "status": "failed",
                            "nodeId": node, "executionBackend": "native", "finishedAt": 20,
                            "error": crate::coding_agent::SAVED_CODEX_SESSION_UNAVAILABLE,
                            "snapshot": {"agent": agent},
                            "chatExecution": {"messageId": initial},
                        }),
                        None,
                    )?;
                    let run_id = text(&run, "id");
                    db.save_checkpoint_boundary(
                        run_id,
                        &json!({"launched": true, "launchedTurn": initial}),
                    )?;
                    let mut row = db.conversation_boundary(&chat)?.unwrap();
                    row["runId"] = json!(run_id);
                    db.save_conversation_boundary(&row)?;
                    db.put_message(&json!({
                        "id": initial, "chatId": chat, "status": "delivered",
                        "text": "Original fixture input", "createdAt": 1,
                    }))?;
                    db.0.execute(
                        "UPDATE chat_messages SET created_at=10 WHERE chat_id=? AND id=?",
                        rusqlite::params![chat, earlier],
                    )?;
                    let chat = db.conversation(&chat)?.unwrap();
                    assert!(
                        !crate::conversation_lifecycle::retained_session_verification_pending(
                            db, &chat, &run,
                        )?
                    );
                    assert!(
                        !crate::conversation_lifecycle::has_retained_session_restart(
                            db,
                            &chat,
                            Some(&run),
                        )?
                    );
                    assert!(
                        crate::worker::checkpoint::RunCheckpoint::retained_codex_replay_refused_in(
                            db, &run,
                        )?
                    );
                    Ok(())
                }
            })
            .await
            .unwrap();
        context.event["payload"]["id"] = json!("after-unconfirmed-native-lookup");
        let later = submit(&service, &context, &args).await.unwrap();
        assert_eq!(later["chatId"], chat);
        let later = text(&later, "messageId").to_owned();
        service
            .store
            .read(move |db| {
                assert!(db.conversation(&chat)?.unwrap().paused);
                let queued = db
                    .conversation_messages(&chat)?
                    .into_iter()
                    .filter(|message| message.status == cairn_contracts::MessageStatus::Queued)
                    .map(|message| message.id.clone())
                    .collect::<Vec<_>>();
                assert_eq!(queued, [earlier, later]);
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }
}
