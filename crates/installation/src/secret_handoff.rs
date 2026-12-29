//! Private one-use browser requests. Request views and state transitions never
//! carry a value. Even an approved reference is separate from the public record.
use crate::{
    authorization::Authorization,
    config::{id, now},
    error::{Error, Result, required},
    project_workspaces,
    service::Service,
    store::Db,
    validation::{text, uuid},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod references;

use references::{Source, account, eligible};
pub(crate) use references::{manage as references, remove_account, remove_agent};

const TTL: i64 = 10 * 60 * 1000;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Pending,
    Approved,
    Denied,
    Withdrawn,
    Revoked,
    Consumed,
    Expired,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    request_id: uuid::Uuid,
    origin: String,
    selector: String,
}

impl Target {
    fn check(&self) -> Result<()> {
        static SELECTOR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r#"^(?:#[-_a-zA-Z][-_a-zA-Z0-9]*|input\[(?:name|id|type)="[-_.a-zA-Z0-9]+"\])$"#,
            )
            .unwrap()
        });
        if self.origin.len() > 300
            || !url::Url::parse(&self.origin).is_ok_and(|url| {
                url.scheme() == "https" && url.origin().ascii_serialization() == self.origin
            })
        {
            return Err(Error::bad(
                "Supply only the canonical HTTPS origin, without a path.",
            ));
        }
        if self.selector.len() > 150 || !SELECTOR.is_match(&self.selector) {
            return Err(Error::bad(
                r#"Use #id or input[name="field"], input[id="field"] or input[type="password"]."#,
            ));
        }
        crate::chats::sensitive_text::check(&self.selector)?;
        crate::chats::sensitive_text::check(&self.origin)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Request {
    agent: String,
    revision: String,
    lineage: Vec<(String, String)>,
    target: Target,
    status: Status,
    expires_at: i64,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Approval {
    agent: String,
    connection_revision: String,
    profile: Option<String>,
    source: Source,
}

fn denied() -> Error {
    Error::forbidden(
        "Private request unavailable. Check its status, destination and current grants.",
    )
}

fn conflict() -> Error {
    Error::conflict("This request or its permissions changed. Refresh and try again.")
}

fn agent(db: &Db<'_>, chat: &str) -> Result<String> {
    uuid(chat)?;
    let conversation = crate::chats::conversation(db, chat)?;
    if conversation.lifecycle != cairn_contracts::ConversationLifecycle::Active {
        return Err(denied());
    }
    Ok(conversation.agent_id)
}

fn key(chat: &str, request: &uuid::Uuid) -> String {
    format!("secret-request:{chat}:{request}")
}

fn approval_key(chat: &str, request: &uuid::Uuid) -> String {
    format!("secret-use:{chat}:{request}")
}

impl Request {
    fn view(&self) -> Value {
        json!({
            "requestId": self.target.request_id,
            "origin": self.target.origin,
            "selector": self.target.selector,
            "status": self.status,
            "expiresAt": self.expires_at,
        })
    }

    fn live(&self, db: &Db<'_>, chat: &str) -> Result<()> {
        let run = db.run(chat)?.ok_or_else(denied)?;
        let current = db.agent_snapshot(&self.agent)?.ok_or_else(denied)?;
        let granted = &run["snapshot"]["agent"];
        if self.revision != current["revision"]
            || self.agent != granted["id"]
            || crate::service::policy(&current)["browser"] != true
            || crate::service::policy(granted)["browser"] != true
            || self.lineage != crate::delegation::requester_profiles(db, &run)?
        {
            return Err(denied());
        }
        crate::delegation::authorize_run(db, &run)
    }

    fn refresh(&mut self, db: &Db<'_>, chat: &str, agent_id: &str) -> Result<()> {
        if !matches!(self.status, Status::Pending | Status::Approved) {
            return Ok(());
        }
        if self.expires_at <= now() {
            self.status = Status::Expired;
        } else if self.agent != agent_id || self.live(db, chat).is_err() {
            self.status = Status::Revoked;
        } else if self.status == Status::Approved {
            let approval = db.kv_as::<Approval>(&approval_key(chat, &self.target.request_id))?;
            if !approval.is_some_and(|approval| {
                approval.agent == self.agent
                    && account(db, &self.agent, &approval.source.account_id)
                        .is_ok_and(|instance| instance.revision == approval.connection_revision)
            }) {
                self.status = Status::Revoked;
            }
        }
        Ok(())
    }

    fn load(db: &Db<'_>, chat: &str, request: &uuid::Uuid) -> Result<Self> {
        let mut current = required(
            db.kv_as::<Self>(&key(chat, request))?,
            "Private request not found.",
        )?;
        current.refresh(db, chat, &agent(db, chat)?)?;
        Ok(current)
    }

    fn finish(&mut self, db: &Db<'_>, chat: &str, status: Status) -> Result<()> {
        self.status = status;
        db.delete(&approval_key(chat, &self.target.request_id))?;
        db.set_as(&key(chat, &self.target.request_id), self, None)
    }
}

fn requests(db: &Db<'_>, chat: &str, agent_id: &str) -> Result<Vec<Request>> {
    let mut list = Vec::new();
    for (_, mut request) in db.keys_as::<Request>(&format!("secret-request:{chat}:"))? {
        request.refresh(db, chat, agent_id)?;
        list.push(request);
    }
    list.sort_by_key(|r| r.expires_at);
    Ok(list)
}

fn list(db: &Db<'_>, chat: &str) -> Result<Value> {
    let agent = agent(db, chat)?;
    let requests = requests(db, chat, &agent)?
        .iter()
        .map(Request::view)
        .collect::<Vec<_>>();
    Ok(json!({ "agentId": agent, "requests": requests }))
}

fn create(db: &Db<'_>, chat: &str, caller: &str, target: Target) -> Result<Value> {
    target.check()?;
    if agent(db, chat)? != caller {
        return Err(denied());
    }
    let identity = key(chat, &target.request_id);
    if let Some(mut existing) = db.kv_as::<Request>(&identity)? {
        if existing.target != target || existing.agent != caller {
            return Err(conflict());
        }
        existing.refresh(db, chat, caller)?;
        return Ok(existing.view());
    }

    let used = format!("secret-used:{chat}:{}", target.request_id);
    if db.kv(&used)?.is_some() {
        return Err(conflict());
    }
    if eligible(db, caller)?.is_empty() {
        return Err(Error::forbidden(
            "No readable 1Password account is granted. Never ask for a password in chat.",
        ));
    }

    let entries = requests(db, chat, caller)?;
    let active = |r: &&Request| matches!(r.status, Status::Pending | Status::Approved);
    if entries.iter().filter(active).count() >= 5 {
        return Err(Error::conflict(
            "Resolve a private request before creating another.",
        ));
    }
    if entries.len() >= 30
        && let Some(old) = entries.iter().find(|r| !active(r))
    {
        db.delete(&key(chat, &old.target.request_id))?;
        db.delete(&approval_key(chat, &old.target.request_id))?;
    }
    let request = Request {
        agent: caller.to_owned(),
        revision: db.agent(caller)?.ok_or_else(denied)?.revision,
        lineage: crate::delegation::requester_profiles(db, &db.run(chat)?.ok_or_else(denied)?)?,
        target,
        status: Status::Pending,
        expires_at: now() + TTL,
    };
    db.set(&used, &json!(true), None)?;
    db.set_as(&identity, &request, None)?;
    Ok(request.view())
}

fn cancel(db: &Db<'_>, chat: &str, request: &uuid::Uuid, action: &str) -> Result<Value> {
    let mut current = Request::load(db, chat, request)?;
    let next = match (current.status, action) {
        (Status::Pending, "deny") => Status::Denied,
        (Status::Approved, "revoke") => Status::Revoked,
        (Status::Pending | Status::Approved, "withdraw") => Status::Withdrawn,
        _ => return Err(conflict()),
    };
    current.finish(db, chat, next)?;
    Ok(current.view())
}

pub(crate) fn tool() -> Value {
    json!({
        "name": "secret_request",
        "description": "Privately ask the owner to choose a granted 1Password field for ONE browser fill. Never ask for values or codes in chat. create requires a stable UUID requestId, HTTPS origin (no path) and a unique top-level input selector (#id or input[name=\"field\"]). Use list to check status. Only approved permits browser_fill with the exact selector and secret {requestId}, without submit, within ten minutes. withdraw retires your request. Respect denial or expiration. Ordinary answers never approve a request.",
        "inputSchema": {
            "type": "object",
            "required": ["action"],
            "additionalProperties": false,
            "properties": {
                "action": { "type": "string", "enum": ["create", "list", "withdraw"] },
                "requestId": { "type": "string", "format": "uuid" },
                "origin": { "type": "string", "maxLength": 300 },
                "selector": { "type": "string", "maxLength": 150 },
            },
        },
    })
}

pub(crate) async fn workspace(s: &Service, token: &str, mut input: Value) -> Result<Value> {
    let (_, proof) = project_workspaces::authorize_with_proof(s, token).await?;
    let token = token.to_owned();
    let action = text(&input, "action").to_owned();
    if let Some(object) = input.as_object_mut() {
        object.remove("action");
    }
    let execute = move |db: &Db<'_>| {
        proof.authorize(db)?;
        let run = crate::browser_profiles::authorize_run_in(db, &token)?;
        let chat = text(&run, "chatId");
        let caller = text(&run["snapshot"]["agent"], "id");
        if caller != agent(db, chat)? {
            return Err(denied());
        }
        match action.as_str() {
            "create" => create(db, chat, caller, parse(input)?),
            "list" => list(db, chat),
            "withdraw" => cancel(db, chat, &parse(input["requestId"].clone())?, "withdraw"),
            _ => Err(denied()),
        }
    };
    s.store.transaction(move |db| execute(db)).await
}

fn parse<T: serde::de::DeserializeOwned>(input: Value) -> Result<T> {
    serde_json::from_value(input).map_err(|_| Error::bad("Invalid private request."))
}

pub(crate) async fn manage(s: &Service, input: Value, auth: Authorization) -> Result<Value> {
    let args: cairn_contracts::SecretRequestManagement = parse(input)?;
    let chat = args.chat_id.to_string();
    auth.recheck().await?;
    if args.action == "list" {
        return s
            .store
            .read_snapshot(move |db| {
                auth.authorize(db)?;
                list(db, &chat)
            })
            .await;
    }
    s.store
        .transaction(move |db| {
            auth.authorize(db)?;
            if !matches!(args.action.as_str(), "withdraw" | "revoke") {
                return Err(denied());
            }
            cancel(
                db,
                &chat,
                &args.request_id.ok_or_else(denied)?,
                &args.action,
            )?;
            list(db, &chat)
        })
        .await
}

/// Called only by the authenticated owner HTTP route. No tool can dispatch
/// here. Approval never delivers a chat message or a questionnaire answer.
pub(crate) async fn decide(s: &Service, input: Value) -> Result<Value> {
    let chat = text(&input, "chatId").to_owned();
    uuid(&chat)?;
    let request = parse(input["requestId"].clone())?;
    let proof = if input["action"] == "approve" {
        let run = s.store.run(&chat).await?;
        // The owner may respond between turns. A live execution grant is
        // required only at creation and consumption.
        let proof = crate::capabilities::plugin_packages::Authority::default();
        Some(crate::delegation::authorize_async_with(s, &run, proof).await?)
    } else {
        None
    };
    s.store
        .transaction(move |db| {
            let action = text(&input, "action");
            if action != "approve" {
                return cancel(db, &chat, &request, action);
            }
            proof.ok_or_else(denied)?.authorize(db)?;
            let mut current = Request::load(db, &chat, &request)?;
            if current.status != Status::Pending {
                return Err(conflict());
            }
            let agent = &current.agent;
            let (source, profile) = references::select(db, agent, &input)?;
            source.require_verified(db, agent, text(&input, "verification"))?;
            let approval = Approval {
                agent: agent.clone(),
                connection_revision: account(db, agent, &source.account_id)?.revision,
                profile,
                source,
            };
            db.set_as(
                &approval_key(&chat, &request),
                &approval,
                Some(current.expires_at),
            )?;
            current.status = Status::Approved;
            db.set_as(&key(&chat, &request), &current, None)?;
            Ok(current.view())
        })
        .await
}

fn approved(db: &Db<'_>, token: &str, target: &Target) -> Result<(String, Request, Approval)> {
    let run = crate::browser_profiles::authorize_run_in(db, token)?;
    let chat = text(&run, "chatId");
    let current = Request::load(db, chat, &target.request_id)?;
    if current.status != Status::Approved
        || current.target != *target
        || current.agent != run["snapshot"]["agent"]["id"]
        || crate::chats::planning(&run)
    {
        return Err(denied());
    }
    let approval = db
        .kv_as(&approval_key(chat, &target.request_id))?
        .ok_or_else(denied)?;
    Ok((chat.to_owned(), current, approval))
}

/// Read outside the writer. Only the transaction winning the comparison
/// releases the bytes to the private browser bridge. Failed reads leave the
/// approval usable. A lost response after commit burns it.
pub(crate) async fn fill(s: &Service, token: &str, input: Value) -> Result<Value> {
    let target: Target = parse(input)?;
    let (_, proof) = project_workspaces::authorize_with_proof(s, token).await?;
    let read_target = target.clone();
    let read_token = token.to_owned();
    let (_, _, approval) = s
        .store
        .read_snapshot(move |db| {
            proof.authorize(db)?;
            approved(db, &read_token, &read_target)
        })
        .await?;
    let payload = json!({
        "plugin": "onepassword",
        "command": "read",
        "args": ["--account", approval.source.account_id, approval.source.reference],
    });
    let result = crate::plugins::agents::command(s, token, &payload)
        .await
        .map_err(|_| denied())?;
    if result["output"] != "secret" || text(&result, "value").chars().count() < 3 {
        return Err(denied());
    }
    let (_, proof) = project_workspaces::authorize_with_proof(s, token).await?;
    let token = token.to_owned();
    s.store
        .transaction(move |db| {
            proof.authorize(db)?;
            let (chat, mut current, actual) = approved(db, &token, &target)?;
            if actual != approval {
                return Err(conflict());
            }
            current.finish(db, &chat, Status::Consumed)
        })
        .await?;
    Ok(result)
}
