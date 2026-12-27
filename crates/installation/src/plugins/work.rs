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
    worker::checkpoint::RunCheckpoint,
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
    "provider-ready",
    "provider-webhook",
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
    if !connection.unlimited_messages && count >= u64::from(connection.max_messages_per_hour) {
        return Err(Error::too_many_requests(
            "Connection message limit reached.",
        ));
    }
    let mut counters = vec![(rate_key, count)];
    // Keep counting during an unlimited interval in case the owner restores the caps.
    if connection.access_mode == AccessMode::Everyone {
        let key = format!("plugin-rate:{}:{author}:{hour}", connection.id);
        let personal = used(&key)?;
        if !connection.unlimited_messages
            && personal >= u64::from(connection.max_per_person_per_hour)
        {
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
    let reply_to = text(args, "replyTo").to_owned();
    let delivery = if args["preferSteer"] == true {
        crate::chats::Delivery::SteerWhenReady
    } else {
        crate::chats::Delivery::AsRequested
    };
    let reply = args.get("reply").cloned().unwrap_or(Value::Null);
    if content.len() > 50_000
        || thread.chars().count() > 200
        || (shared && thread.is_empty())
        || (!reply_to.is_empty() && (!shared || reply_to.chars().count() > 200))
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
                // A direct reply names a previous shared message. Its own ID becomes
                // an alias, so a reply to that reply still reaches the original thread.
                // Never look up a personal binding through this path.
                let parent = if reply_to.is_empty() {
                    None
                } else {
                    db.kv(&binding(&connection, &author, &reply_to, true))?
                };
                let bound = parent.or(db.kv(&binding_key)?)
                    .and_then(|value| value.as_str().map(str::to_owned));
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
                        let previous = db.run(text(&chat, "id"))?;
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
                let owner = db.kv(&owner_key)?.unwrap_or_default();
                let started_by = owner["startedBy"].as_str().unwrap_or(&author);
                let root = owner["thread"].as_str().unwrap_or(&thread);
                db.set(
                    &owner_key,
                    &json!({ "connectionId": connection.id, "thread": root, "startedBy": started_by }),
                    None,
                )?;
                Ok(Ok((chat_id, root.to_owned())))
            })
            .await?
    };
    let (chat_id, thread) = match resolved {
        Ok(chat_id) => chat_id,
        Err(receipt) => return Ok(receipt),
    };
    // A stopped turn whose own message is still held is recovered by Cairn's resume path,
    // which also restores the checkpoint budget. Otherwise the plugin's message starts the
    // next turn, as a person's does (ADR-0091).
    let chat = s.conversation_boundary(&chat_id).await?;
    let mut native_queue = None;
    let existing_run = {
        let chat_id = chat_id.clone();
        s.store.read(move |db| db.run(&chat_id)).await?
    };
    if let Some(run) = existing_run {
        // A turn whose message went back to its author is over, held messages or not.
        let (held, resume_queue) = s
            .store
            .read({
                let (chat_id, run) = (chat_id.clone(), run.clone());
                move |db| {
                    let held = crate::chats::turn_held(db, &chat_id, &run)?
                        && !crate::chats::turn_returned(db, &chat_id)?;
                    Ok((held, held && crate::chats::resume_native_queue(db, &run)?))
                }
            })
            .await?;
        if crate::run_status::RunStatus::of(&run)
            .is_some_and(crate::run_status::RunStatus::is_resumable)
            && chat["cancelledByDeletion"] != true
            && held
        {
            if resume_queue {
                // Commit the author's grant only with the unpause and message below.
                native_queue = Some(run["chatExecution"]["messageId"].clone());
            } else {
                let expected = expected.clone();
                let event = event.clone();
                let origin = origin.clone();
                let resumed = chat_id.clone();
                s.worker
                    .resume_authorized(s, &chat_id, move |db| {
                        admit(db, &expected, &event)?;
                        crate::native::policy::authorize_run_in(db, &resumed, &origin)
                    })
                    .await?;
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
            if let Some(expected_turn) = native_queue {
                let current = db.run(&chat_id)?;
                let same_turn = current.as_ref().is_some_and(|current| {
                    current["chatExecution"]["messageId"] == expected_turn
                        && crate::run_status::RunStatus::of(current)
                            .is_some_and(crate::run_status::RunStatus::is_resumable)
                });
                if !same_turn {
                    return Err(Error::conflict("Conversation changed before queue resume."));
                }
                crate::native::policy::authorize_run_in(db, &chat_id, &origin)?;
                crate::chats::pause_in(db, &chat_id, false)?;
            } else {
                chat["paused"] = json!(false);
                db.save_conversation_boundary(&chat)?;
            }
            let counters = limits(db, &connection, &author, plugins.rate_limit_now())?;
            let message_id = id();
            let message = crate::chats::parse_message(json!({
                "id": message_id,
                "text": content,
                "attachmentIds": attachment_ids,
            }))?;
            let queued = crate::chats::send_with_delivery(
                db, &chat_id, message, None, &origin, delivery,
            )?;
            crate::admission_priority::record_plugin_person(db, &message_id)?;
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

async fn conversation_resolver(
    s: &Service,
    context: &Context,
    args: &Value,
    denial: &'static str,
) -> Result<impl Fn(&Db<'_>) -> Result<String> + Clone + Send + 'static> {
    if !personal(&context.event) {
        return Err(Error::forbidden(denial));
    }
    ensure_owner(s, &context.connection).await?;
    let (expected, event, input) = (
        context.connection.clone(),
        context.event.clone(),
        args.clone(),
    );
    Ok(move |db: &Db<'_>| {
        let (connection, author) = admit(db, &expected, &event)?;
        conversation(db, &connection, &author, &input)
    })
}

/// Checks whether the event's author may control this conversation before a plugin
/// accumulates partial answers. Final answer/cancel effects recheck independently.
pub async fn check(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    let resolve =
        conversation_resolver(s, context, args, "Only a person can control the agent.").await?;
    let chat = s.store.read(move |db| resolve(db)).await?;
    Ok(json!({ "conversation": chat }))
}

/// `conversations.answer`: answers a pending agent question for a person who is allowed
/// on this connection, in a conversation this connection started.
pub async fn answer(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    let resolve =
        conversation_resolver(s, context, args, "Only a person can answer the agent.").await?;
    let chat = s.store.read(move |db| resolve(db)).await?;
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
    let message_id = id();
    let input = json!({ "id": message_id, "answers": answers });
    let answered = crate::native::policy::DELEGATION
        .scope(
            origin(context),
            s.question_answer_authorized(&chat, question, input, move |db| {
                crate::admission_priority::record_plugin_person(db, &message_id)
            }),
        )
        .await?;
    Ok(json!({ "status": answered["status"] }))
}

/// `conversations.cancel`: stops the agent's current work, like Stop in Cairn. The next
/// message from the platform resumes the conversation.
pub async fn cancel(s: &Service, context: &Context, args: &Value) -> Result<Value> {
    let resolve =
        conversation_resolver(s, context, args, "Only a person can stop the agent.").await?;
    let read = resolve.clone();
    let chat = s.store.read(move |db| read(db)).await?;
    let target = chat.clone();
    s.worker
        .stop_chat_authorized(s, &chat, move |db| {
            if resolve(db)? != target {
                return Err(Error::conflict("The conversation changed before Stop."));
            }
            Ok(())
        })
        .await?;
    Ok(json!({ "stopped": true, "conversation": chat }))
}

/// Where the admitted message stands in its conversation's run.
enum Turn {
    Waiting,
    Scheduled,
    Working {
        delivered: i64,
        run: String,
        question_turn: Option<String>,
        wakeup_event: Option<i64>,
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

/// How long an account wait lasts before a failed turn answers the person.
const ACCOUNT_WAIT_REPLY_MS: i64 = 2 * 60_000;

fn turn(db: &Db<'_>, connection: &Connection, delivery: &Delivery) -> Result<Turn> {
    debug_assert!(!db.0.is_autocommit());
    if delivery.revision != connection.revision || !connection.allows(&delivery.user_id) {
        return Err(Error::forbidden("Reply authorization was revoked."));
    }
    let chat = db
        .conversation(&delivery.chat_id)?
        .ok_or_else(|| Error::not_found("Conversation no longer exists."))?;
    if chat.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Err(Error::forbidden("Conversation is no longer active."));
    }
    let run_id = delivery.chat_id.clone();
    let Some(run) = db.run(&run_id)? else {
        return Ok(Turn::Waiting);
    };
    // The stopped turn starts again on another coding agent.
    let switching = crate::chats::coding_agent::pending_for_run(db, &run_id)?;
    let mut pending_wakeup = None;
    if let Some(wakeup) = &chat.wakeup
        && crate::chats::continuation::takeover_pending(db, &chat, &run)?
    {
        pending_wakeup = Some(wakeup.id.as_str());
    }
    let delivered: Option<(i64, Option<String>)> = db.0.query_row(
        "SELECT id,json_extract(payload,'$.turnMessageId') FROM events
         WHERE chat_id=?1 AND type='chat.user' AND json_extract(payload,'$.messageId')=?2 ORDER BY id LIMIT 1",
        rusqlite::params![run_id, delivery.id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    let Some((delivered, delivered_turn)) = delivered else {
        if db
            .conversation_message(&chat.id, &delivery.id)?
            .is_some_and(|message| message.status == cairn_contracts::MessageStatus::Queued)
            && (RunCheckpoint::wait_launch_claimed_in(db, &run)?
                || crate::chats::continuation::preserves_queue(db, &chat, &run)?)
        {
            return Ok(Turn::Waiting);
        }
        // Queued requests can fail before their message reaches the agent.
        return Ok(match run["status"].as_str() {
            Some("failed" | "interrupted") if !switching => Turn::Stopped { failed: true },
            Some("cancelled") if !switching => Turn::Stopped { failed: false },
            _ => Turn::Waiting,
        });
    };
    // A stopped attempt does not end this delivery if the matching wakeup is pending
    // or actually launched. A later unrelated turn cannot suppress an ordinary Stop.
    let mut statement = db.0.prepare_cached(
        "SELECT e.id, CASE WHEN e.type<>'status' THEN e.type
                WHEN json_type(e.payload,'$.switchedTurnId') IS 'text' THEN 'retry.scheduled'
                WHEN e.text='cancelled' THEN 'cancelled' ELSE 'stopped' END,
            CASE WHEN e.type='chat.wakeup' THEN json_extract(e.payload,'$.id') END,
            CASE WHEN e.type='chat.wakeup' THEN json_extract(e.payload,'$.messageId') END,
            CASE WHEN e.type='status' AND e.text='cancelled'
                AND json_type(e.payload,'$.switchedTurnId') IS NOT 'text' THEN stopped_turn_events.turn_id END,
            CASE WHEN e.type='chat.user' THEN json_extract(e.payload,'$.turnMessageId') END
         FROM events e LEFT JOIN stopped_turn_events ON stopped_turn_events.event_id=e.id
         WHERE e.chat_id=?1 AND e.id>?2
         AND (e.type IN ('turn.started','turn.completed','turn.failed','retry.scheduled','chat.wakeup')
              OR (e.type='chat.user' AND json_type(e.payload,'$.turnMessageId')='text')
              OR (e.type='status' AND (e.text IN ('failed','cancelled','interrupted')
                  OR json_type(e.payload,'$.switchedTurnId')='text')))
         AND NOT (e.type='status' AND e.text='cancelled'
             AND json_type(e.payload,'$.waitTakeoverWakeupId') IS 'text'
             AND (json_extract(e.payload,'$.waitTakeoverWakeupId') IS ?3 OR EXISTS (
                 SELECT 1 FROM events w WHERE w.chat_id=e.chat_id AND w.id>e.id
                   AND w.type='chat.wakeup'
                   AND json_extract(w.payload,'$.id')=json_extract(e.payload,'$.waitTakeoverWakeupId')
             )))
         AND NOT (e.type IN ('turn.completed','turn.failed') AND json_type(e.payload,'$.afterStop') IS 'true')
         ORDER BY e.id",
    )?;
    let mut history = statement
        .query_map(
            rusqlite::params![run_id, delivered, pending_wakeup],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?
                        .zip(row.get::<_, Option<String>>(3)?),
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    // Both scheduled and explicitly resumed waits continue their parent message.
    // A goal or another turn must never export its answer to this delivery.
    let owns_turn = delivered_turn
        .as_deref()
        .is_none_or(|turn| turn == delivery.id);
    let mut message = delivered_turn.unwrap_or_else(|| delivery.id.clone());
    let mut resumed_at = delivered;
    let mut cancelled_at = None;
    let mut next_turn = None;
    for (index, (event, kind, wakeup, stopped_turn, user_turn)) in history.iter().enumerate() {
        // Steering still belongs to this turn. A new message starting its own
        // turn ends the search, even if the old stop did not publish an event.
        if user_turn
            .as_deref()
            .is_some_and(|turn| turn != message.as_str())
        {
            next_turn = Some(index);
            break;
        }
        if kind == "chat.wakeup" {
            let Some((id, previous)) = wakeup else {
                next_turn = Some(index);
                break;
            };
            if previous != &message || crate::chats::goals::owns(id) {
                next_turn = Some(index);
                break;
            }
            message.clone_from(id);
            resumed_at = *event;
        }
        if stopped_turn.as_deref() == Some(message.as_str()) {
            cancelled_at = Some(*event);
        }
    }
    if let Some(index) = next_turn {
        history.truncate(index);
    }
    history.retain(|(_, _, _, _, user_turn)| user_turn.is_none());

    // A failed turn is final only once Cairn stops working on its message: an automatic
    // retry, another account or a recovered controller continues it, and a later turn answers.
    // A scheduled retry says so until the run stops; otherwise the run still works on this
    // message.
    let current = run["chatExecution"]["messageId"] == message.as_str();
    let pending_resume = current && pending_wakeup.is_some();
    let active = switching
        || crate::run_status::RunStatus::of(&run)
            .is_some_and(crate::run_status::RunStatus::is_active);
    // A successful provider turn can merely confirm a scheduled wait. Keep the
    // delivery open even while that completion is still being finalized.
    let scheduled = current
        && next_turn.is_none()
        && !chat.environment_expired
        && chat.wakeup.as_ref().is_some_and(|wait| {
            wait.message_id.as_deref() == Some(message.as_str())
                && !crate::chats::goals::owns(&wait.id)
        })
        && ((active && !chat.paused && run["cancelRequestedAt"].is_null())
            || crate::chats::continuation::resumable(&chat, Some(&run)));

    // Waiting for an account can last hours: once it lasts, the failure answers the person
    // meanwhile. A quick switch to another account, recovery and capacity waits continue the
    // message; a wait for the person to reconnect an account answers at once. These are the
    // waits clients show as account waits.
    let reason = text(&run, "accountWaitReason");
    let account_wait = reason.starts_with("Usage exhausted.")
        || (reason.starts_with("Waiting for a ")
            && reason.contains(" account with available usage."));
    let since: Option<i64> = if account_wait {
        db.0.query_row(
            "SELECT created_at FROM events WHERE chat_id=?1 AND id>?2 AND type='status' AND (text=?3 OR (?4 AND text LIKE 'Usage exhausted.%')) ORDER BY id DESC LIMIT 1",
            rusqlite::params![run_id, delivered, reason, reason.starts_with("Usage exhausted.")], |row| row.get(0),
        ).optional()?
    } else {
        None
    };
    let waiting_for_account = !switching
        && (!run["accountRequired"].is_null()
            || (account_wait && since.is_some_and(|since| now() - since >= ACCOUNT_WAIT_REPLY_MS)));
    let turn_end = |kind: &str| matches!(kind, "turn.completed" | "turn.failed");
    let stopped = |kind: &str| match kind {
        "cancelled" => Some("cancelled"),
        "stopped" => Some("failed"),
        _ => None,
    };
    for (index, (end, kind, _, _, _)) in history.iter().enumerate() {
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
        // A provider completion can arrive after Cairn accepted Stop. The
        // accepted continuation still owns this delivery.
        if *end < resumed_at || pending_resume {
            continue;
        }
        let failed = kind == "turn.failed";
        if scheduled && !failed {
            return Ok(Turn::Scheduled);
        }
        if failed && cancelled_at.is_some_and(|cancelled| *end < cancelled) {
            continue;
        }
        let mut rest = history[index + 1..].iter();
        let retried = rest
            .next()
            .is_some_and(|(_, next, _, _, _)| next == "retry.scheduled");
        let stop = retried
            .then(|| rest.find(|(_, next, _, _, _)| stopped(next).is_some() || turn_end(next)))
            .flatten()
            .and_then(|(stop, next, _, _, _)| stopped(next).map(|status| (*stop, status)));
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
        let later = history[index + 1..]
            .iter()
            .any(|(_, next, _, _, _)| turn_end(next));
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

    if next_turn.is_some() {
        return Ok(Turn::Stopped { failed: false });
    }
    if pending_resume {
        return Ok(Turn::Waiting);
    }
    match run["status"].as_str() {
        Some("failed" | "interrupted") if !switching => Ok(Turn::Stopped { failed: true }),
        Some("cancelled") if !switching => Ok(Turn::Stopped { failed: false }),
        _ => Ok(Turn::Working {
            delivered: resumed_at,
            run: run_id,
            question_turn: owns_turn.then_some(message),
            wakeup_event: (resumed_at != delivered).then_some(resumed_at),
        }),
    }
}

/// Read authorization, run state, wakeups and their event history together.
fn read_turn<T>(
    db: &Db<'_>,
    expected: &Connection,
    delivery: &Delivery,
    project: impl FnOnce(&Db<'_>, &Connection, Turn) -> Result<T>,
) -> Result<T> {
    let tx = rusqlite::Transaction::new_unchecked(db.0, rusqlite::TransactionBehavior::Deferred)?;
    let snapshot = Db(&tx);
    let connection = authorize(&snapshot, expected)?;
    let phase = turn(&snapshot, &connection, delivery)?;
    project(&snapshot, &connection, phase)
}

/// The agent's final answer for the admitted message, with deliverables published
/// during that turn. Never exports tools, reasoning or unrelated turns.
#[derive(Debug)]
pub struct Reply {
    /// All messages that joined a single turn share this delivery nonce source.
    pub response_id: String,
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
    s.store.read(move |db| read_turn(db, &expected, &delivery, |db, _, phase| {
        match phase {
            Turn::Waiting | Turn::Scheduled | Turn::Working { .. } => Ok(None),
            Turn::Stopped { failed: false } => Ok(Some(Reply { response_id: delivery.id.clone(), text: "Stopped. Write again to continue.".into(), status: "cancelled", files: Vec::new() })),
            Turn::Stopped { failed: true } => Ok(Some(Reply { response_id: delivery.id.clone(), text: "The agent could not finish this request. Review the conversation in Cairn.".into(), status: "failed", files: Vec::new() })),
            Turn::Done { delivered, end, run, status } => {
                // A retried, resumed or moved turn answers with its last attempt.
                let answered: i64 = db.0.query_row(
                    "SELECT COALESCE(MAX(id), ?2) FROM events WHERE chat_id=?1 AND (type IN ('retry.scheduled','chat.wakeup') OR type='status' AND json_extract(payload,'$.switchedTurnId') IS NOT NULL) AND id>?2 AND id<?3",
                    rusqlite::params![run, delivered, end], |row| row.get(0),
                )?;
                let final_text: Option<String> = db.0.query_row(
                    "SELECT json_extract(payload,'$.item.text') FROM events WHERE chat_id=?1 AND id>?2 AND id<?3 AND json_extract(payload,'$.item.type')='agent_message' ORDER BY id DESC LIMIT 1",
                    rusqlite::params![run, answered, end], |row| row.get(0),
                ).optional()?.flatten();
                let mut statement = db.0.prepare(
                    "SELECT payload FROM events WHERE chat_id=?1 AND type='artifact' AND id>?2 AND id<?3 ORDER BY id LIMIT 10",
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
                let response_id = crate::auth::hex_digest(&format!("{run}:{end}"));
                Ok(Some(Reply { response_id, text, status, files }))
            }
        }
    })).await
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
        .read(move |db| read_turn(db, &expected, &delivery, |db, _, phase| {
            let (delivered, run, resumed) = match phase {
                Turn::Waiting => return Ok(Some(json!({ "state": "queued" }))),
                Turn::Scheduled => return Ok(Some(json!({
                    "state": "working", "step": "Waiting for a scheduled check",
                }))),
                Turn::Working { delivered, run, wakeup_event, .. } => (delivered, run, wakeup_event.is_some()),
                _ => return Ok(None),
            };
            let latest: Option<String> = db.0.query_row(
                "SELECT payload FROM events WHERE chat_id=?1 AND id>?2 AND type IN ('item.started','item.completed') ORDER BY id DESC LIMIT 1",
                rusqlite::params![run, delivered], |row| row.get(0),
            ).optional()?;
            let item = latest.and_then(|payload| serde_json::from_str::<Value>(&payload).ok()).unwrap_or(Value::Null);
            let step = step(&item["item"]);
            let step = if resumed { format!("Resumed · {step}") } else { step };
            Ok(Some(json!({ "state": "working", "step": step })))
        }))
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
            read_turn(db, &expected, &delivery, |db, connection, phase| {
                let Turn::Working {
                    run,
                    question_turn: Some(message_id),
                    wakeup_event,
                    ..
                } = phase
                else {
                    return Ok(Vec::new());
                };
                let execution = db.run(&run)?.unwrap_or(Value::Null);
                if execution["chatExecution"]["messageId"] != message_id {
                    return Ok(Vec::new());
                }
                let resumed_at = wakeup_event
                    .map(|id| {
                        db.0.prepare_cached(
                            "SELECT created_at FROM events WHERE chat_id=? AND id=?",
                        )?
                        .query_row(rusqlite::params![run, id], |row| row.get::<_, i64>(0))
                    })
                    .transpose()?;
                Ok(db
                    .questions(&delivery.chat_id)?
                    .into_iter()
                    .filter(|question| {
                        question.status == cairn_contracts::QuestionStatus::Pending
                            && resumed_at.is_none_or(|at| {
                                question.created_at.is_some_and(|created| created >= at)
                            })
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
