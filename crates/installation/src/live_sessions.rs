//! The installation checks local rights. Beacon authenticates the machine
//! and issues scoped tickets for the worker and the public preview domain.
use crate::{
    capabilities::ResumeContext,
    error::{Error, Result, required},
    service::Service,
    skills::lifecycle::Authority,
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use cairn_protocol::live::{Kind, Operation, Request, SessionId};
use serde_json::{Value, json};
use std::time::Duration;

fn unavailable() -> Error {
    Error::unavailable("Live is unavailable on Beacon.")
}

fn eligible(run: &Value, allowed: Option<&str>) -> bool {
    let agent = &run["snapshot"]["agent"];
    let id = text(agent, "id");
    if id.is_empty()
        || crate::chats::planning(run)
        || crate::execution::Sandbox::is_read_only(&crate::service::policy(agent)["sandbox"])
    {
        return false;
    }
    // A configured list always wins, including an explicit empty opt-out.
    allowed.map_or_else(
        || id == crate::config::MAIN_AGENT_ID,
        |ids| ids.split(',').any(|entry| entry.trim() == id),
    )
}

fn allowed(run: &Value) -> bool {
    match std::env::var("CAIRN_LIVE_AGENTS") {
        Ok(ids) => eligible(run, Some(&ids)),
        Err(std::env::VarError::NotPresent) => eligible(run, None),
        Err(_) => false,
    }
}

pub(crate) async fn offered(s: &Service, run: &Value) -> bool {
    if !allowed(run) {
        return false;
    }
    let Ok(Some(request)) = crate::relay::live_request(s, reqwest::Method::GET).await else {
        return false;
    };
    request
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .is_ok_and(|response| response.status() == reqwest::StatusCode::NO_CONTENT)
}

fn disabled(body: &Request) -> Result<Value> {
    if matches!(body.operation, Operation::List {}) {
        return Ok(json!({
            "sessions": [],
            "disabled": true,
        }));
    }
    Err(unavailable())
}

async fn gateway(s: &Service, body: &Request) -> Result<Value> {
    let Some(request) = crate::relay::live_request(s, reqwest::Method::POST).await? else {
        return disabled(body);
    };
    let response = request
        .timeout(Duration::from_secs(12))
        .json(body)
        .send()
        .await
        .map_err(|_| unavailable())?;
    match response.status().as_u16() {
        200 => {}
        400 => return Err(Error::bad("Invalid or unsupported Live action.")),
        401 => return Err(Error::unauthorized("Installation identity revoked.")),
        404 | 501 if matches!(body.operation, Operation::List {}) => return disabled(body),
        403 => return Err(Error::forbidden("Live access refused.")),
        404 => return Err(Error::not_found("Live session expired.")),
        409 => {
            return Err(Error::conflict(
                "Live is unavailable during control, before startup or after a capture expires.",
            ));
        }
        429 => return Err(Error::conflict("Live session limit reached.")),
        _ => return Err(unavailable()),
    }
    if response
        .content_length()
        .is_none_or(|size| size > 1_048_576)
    {
        return Err(unavailable());
    }
    let result = response.json().await.map_err(|_| unavailable())?;
    validate_answer(&body.operation, result)
}

fn validate_answer(operation: &Operation, result: Value) -> Result<Value> {
    // Older relays ignore a frame's event and return the unredacted current screen.
    if matches!(operation, Operation::Frame { event: Some(_), .. }) && result["annotated"] != true {
        return Err(Error::unavailable("Live annotation unavailable."));
    }
    Ok(result)
}

async fn check(s: &Service, auth: Authority, chat: String) -> Result<()> {
    auth.recheck(s).await?;
    s.store
        .read(move |db| {
            auth.authorize(db)?;
            crate::conversation_lifecycle::require_active_run(db, &chat)?;
            required(db.conversation(&chat)?, "Chat not found")?;
            Ok(())
        })
        .await
}

pub(crate) async fn manage(s: &Service, context: ResumeContext, input: Value) -> Result<Value> {
    let owner = match &context {
        ResumeContext::Human(account) => Some(account.clone()),
        _ => None,
    };
    let auth = Authority::new(s, context, "manage", false).await?;
    let input: cairn_contracts::ManageLiveSessionInput =
        serde_json::from_value(input).map_err(|error| Error::bad(error.to_string()))?;
    let mut body: Request = serde_json::from_value(serde_json::to_value(input)?)
        .map_err(|_| Error::bad("Invalid Live management action."))?;
    body.owner_id = owner;
    check(s, auth.clone(), body.chat_id.clone()).await?;
    let response = gateway(s, &body).await?;
    check(s, auth, body.chat_id).await?;
    Ok(response)
}

pub(crate) fn tool() -> Value {
    json!({
        "name": "live_session",
        "description": "Start a supervised Live session in this conversation. Requires python3 and aiohttp. Web targets a dedicated development server on loopback. Android requires a disposable running emulator serial and optional absolute APK path (reinstalls on change). Use browser for a private Chromium on the Beacon Live host. Use nodeBrowser for a local test browser with Playwright and Chromium installed on the node. Never enter private credentials on the node. Use frame or input with the session id for browsers or the disposable emulator, ask the user to take control from Live for forms, then wait. Never ask for secrets. Stop when done. Sessions expire after 30 minutes.",
        "inputSchema": {
            "type": "object",
            "required": ["action"],
            "additionalProperties": false,
            "properties": {
                "action": { "enum": ["create", "list", "stop", "frame", "input"] },
                "kind": { "enum": ["web", "browser", "nodeBrowser", "android"] },
                "title": { "type": "string", "maxLength": 80 },
                "port": { "type": "integer", "minimum": 1024, "maximum": 65535 },
                "serial": { "type": "string", "pattern": "^emulator-[0-9]{4,5}$" },
                "apk": { "type": "string", "maxLength": 4096 },
                "id": { "type": "string" },
                "event": {
                    "type": "object",
                    "description": "Browser input includes viewport with size phone, tablet or desktop. Frame returns a JPEG, an opaque reference and optional element bounds, smallest first. To annotate one of the last two captures use frame with reference and marks in normalized image coordinates. The final crop applies after all marks. References expire on takeover or revocation and cannot control the browser.",
                    "properties": {
                        "action": { "enum": ["navigate", "viewport", "tap", "swipe", "key", "text", "dark", "rotate", "resolution", "location"] },
                        "reference": { "type": "string" },
                        "marks": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 32,
                            "items": {
                                "type": "object",
                                "properties": {
                                    "action": { "enum": ["box", "redact", "crop"] },
                                    "x": { "type": "number", "minimum": 0, "maximum": 1 },
                                    "y": { "type": "number", "minimum": 0, "maximum": 1 },
                                    "width": { "type": "number", "exclusiveMinimum": 0, "maximum": 1 },
                                    "height": { "type": "number", "exclusiveMinimum": 0, "maximum": 1 }
                                },
                                "required": ["action", "x", "y", "width", "height"]
                            }
                        },
                        "url": { "type": "string" },
                        "x": { "type": "integer" },
                        "y": { "type": "integer" },
                        "endX": { "type": "integer" },
                        "endY": { "type": "integer" },
                        "key": { "type": "string" },
                        "text": { "type": "string" },
                        "enabled": { "type": "boolean" },
                        "rotation": { "type": "integer", "minimum": 0, "maximum": 3 },
                        "size": { "enum": ["720x1280", "1080x1920", "reset", "phone", "tablet", "desktop"] },
                        "lat": { "type": "number", "minimum": -90, "maximum": 90 },
                        "lon": { "type": "number", "minimum": -180, "maximum": 180 }
                    },
                    "oneOf": [
                        {
                            "required": ["action"],
                            "not": { "anyOf": [{ "required": ["reference"] }, { "required": ["marks"] }] }
                        },
                        { "required": ["reference", "marks"], "not": { "required": ["action"] } }
                    ]
                }
            }
        }
    })
}

fn target(args: &Value) -> Result<(Kind, Value)> {
    let kind: Kind = serde_json::from_value(args["kind"].clone())
        .map_err(|_| Error::bad("Choose a supported Live session kind."))?;
    let mut config = json!({ "kind": kind });
    match kind {
        Kind::Web
            if args["port"]
                .as_u64()
                .is_some_and(|p| (1024..=65535).contains(&p)) =>
        {
            config["port"] = args["port"].clone();
        }
        Kind::Android => {
            let serial = text(args, "serial");
            if !serial.strip_prefix("emulator-").is_some_and(|port| {
                (4..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit())
            }) {
                return Err(Error::bad("Select a disposable Android emulator."));
            }
            config["serial"] = json!(serial);
            if let Some(apk) = args.get("apk") {
                let path = apk.as_str().unwrap_or_default();
                if !path.starts_with('/') || !path.ends_with(".apk") || path.len() > 4096 {
                    return Err(Error::bad("Provide an absolute APK path."));
                }
                config["apk"] = apk.clone();
            }
        }
        Kind::Browser | Kind::NodeBrowser => {}
        Kind::Web => return Err(Error::bad("Choose a development port from 1024 to 65535.")),
    }
    Ok((kind, config))
}

fn command(config: &Value) -> String {
    // No target or ticket can be interpreted as shell or Python source.
    let connector = include_str!("live_sessions/connect.py");
    let launcher = include_str!("live_sessions/python.sh");
    let (runtime, script) = if config["kind"] == "nodeBrowser" {
        let browser = include_str!("../../../live/browser.py");
        (
            "browser",
            STANDARD.encode(format!("{browser}\n{connector}\nrun(Browser)")),
        )
    } else {
        ("connector", STANDARD.encode(format!("{connector}\nrun()")))
    };
    let data = STANDARD.encode(config.to_string());
    format!(
        "live_runtime={runtime}\n{launcher}\nexec \"$live_python\" -I -c 'import base64; exec(base64.b64decode(\"{script}\"))' <<'CAIRN_LIVE'\n{data}\nCAIRN_LIVE"
    )
}

pub(crate) async fn workspace(s: &Service, bearer: &str, args: &Value) -> Result<Value> {
    let run = crate::project_workspaces::authorize(s, bearer).await?;
    let chat = text(&run, "chatId");
    if !allowed(&run) {
        return Err(Error::forbidden(
            "Live requires an authorized writable agent.",
        ));
    }

    if args["action"] != "create" {
        let operation = serde_json::from_value::<Operation>(args.clone())
            .map_err(|_| Error::bad("Invalid Live workspace action."))?;
        if !matches!(
            operation,
            Operation::List {}
                | Operation::Stop { .. }
                | Operation::Frame { .. }
                | Operation::Input { .. }
        ) {
            return Err(Error::forbidden("Live management access is required."));
        }
        let request = Request {
            chat_id: chat.to_owned(),
            owner_id: None,
            operation,
        };
        let response = gateway(s, &request).await?;
        crate::project_workspaces::authorize(s, bearer).await?;
        return Ok(response);
    }

    let (kind, mut config) = target(args)?;
    let mut request = Request {
        chat_id: chat.to_owned(),
        owner_id: None,
        operation: Operation::Create {
            kind,
            title: args["title"].as_str().map(str::to_owned),
        },
    };
    let created = gateway(s, &request).await?;
    let id: SessionId =
        serde_json::from_value(created["session"]["id"].clone()).map_err(|_| unavailable())?;
    config["endpoint"] = created["endpoint"].clone();
    config["ticket"] = created["ticket"].clone();
    let job = json!({
        "name": format!("Live {}", text(args, "kind")),
        "command": command(&config),
    });
    let started = match crate::worker::held::start_job(s, bearer, &job).await {
        Ok(started) => started,
        Err(error) => {
            // Even a lost acknowledgement must leave no reachable producer.
            request.operation = Operation::Stop { id };
            let _ = gateway(s, &request).await;
            return Err(error);
        }
    };
    Ok(json!({
        "jobId": started["jobId"],
        "session": created["session"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotation_does_not_fall_back_to_an_unredacted_frame() {
        let operation = Operation::Frame {
            id: "a".repeat(32).try_into().unwrap(),
            event: Some(serde_json::Map::new()),
        };
        assert!(validate_answer(&operation, json!({ "jpeg": "raw" })).is_err());
        let marked = json!({
            "jpeg": "flattened",
            "annotated": true,
        });
        assert_eq!(validate_answer(&operation, marked.clone()).unwrap(), marked);
    }

    #[test]
    fn only_eligible_writable_agents_can_use_beacon_live() {
        let mut run = json!({
            "snapshot": {
                "agent": {
                    "id": crate::config::MAIN_AGENT_ID,
                    "access": { "sandbox": "yolo" }
                }
            }
        });
        assert!(eligible(&run, None));
        assert!(!eligible(&run, Some("")));
        assert!(!eligible(&run, Some("other")));
        run["snapshot"]["agent"]["id"] = json!("other");
        assert!(!eligible(&run, None));
        assert!(eligible(&run, Some("one, other")));
        run["snapshot"]["agent"]["access"]["sandbox"] = json!("read-only");
        assert!(!eligible(&run, Some("other")));
    }

    #[test]
    fn only_dedicated_emulators_and_development_ports_are_accepted() {
        for args in [
            json!({"kind": "android", "serial": "phone"}),
            json!({"kind": "android", "serial": "emulator-5554", "apk": "../foo.apk"}),
            json!({"kind": "web", "port": 80}),
            json!({"kind": "web", "port": 65536}),
        ] {
            assert!(target(&args).is_err());
        }
        let args = json!({
            "kind": "web",
            "port": 5173,
            "host": "other",
            "human": true,
        });
        assert_eq!(
            target(&args).unwrap().1,
            json!({"kind": "web", "port": 5173})
        );
        let script = command(&json!({"apk": "/untrusted path.apk"}));
        assert!(!script.contains("untrusted"));
        assert!(script.len() < 128 * 1024);
    }
}
