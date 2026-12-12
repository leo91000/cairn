//! Optional interactive sessions. The manager talks only to its configured
//! gateway. A job receives one single-use producer ticket, never the control key.
use crate::{
    capabilities::ResumeContext,
    error::{Error, Result, required},
    service::Service,
    skills::lifecycle::Authority,
    validation::{parse, text},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Duration;

fn unavailable() -> Error {
    Error::unavailable("Live is unavailable. Check the installation's Live gateway.")
}

fn configured() -> bool {
    std::env::var_os("CAIRN_LIVE_MANAGER").is_some()
}

async fn gateway(body: &Value) -> Result<Value> {
    let endpoint = std::env::var("CAIRN_LIVE_MANAGER").map_err(|_| unavailable())?;
    let url = url::Url::parse(&endpoint).map_err(|_| unavailable())?;
    if !(url.scheme() == "https" || url.scheme() == "http" && url.host_str() == Some("127.0.0.1")) {
        return Err(unavailable());
    }
    let file = std::env::var_os("CAIRN_LIVE_KEY_FILE").ok_or_else(unavailable)?;
    let key = tokio::fs::read_to_string(file)
        .await
        .map_err(|_| unavailable())?;
    if key.trim().len() < 32 {
        return Err(unavailable());
    }

    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| unavailable())?
        .post(url)
        .bearer_auth(key.trim())
        .json(body)
        .send()
        .await
        .map_err(|_| unavailable())?;
    match response.status().as_u16() {
        200 => {}
        403 => return Err(Error::forbidden("Live access refused.")),
        404 => return Err(Error::not_found("Live session expired.")),
        409 => {
            return Err(Error::conflict(
                "Waiting for the viewer to return control or the session to start.",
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
    response.json().await.map_err(|_| unavailable())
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
    let human = matches!(context, ResumeContext::Human(_));
    let auth = Authority::new(s, context, "manage", false).await?;
    let mut body = parse("mcp:manage_live_session", input)?;
    let chat = text(&body, "chatId").to_owned();
    check(s, auth.clone(), chat.clone()).await?;
    if !configured() && body["action"] == "list" {
        return Ok(json!({ "sessions": [], "disabled": true }));
    }
    body["human"] = json!(human);
    let response = gateway(&body).await?;
    check(s, auth, chat).await?;
    Ok(response)
}

pub(crate) fn tool() -> Option<Value> {
    configured().then(|| json!({
        "name": "live_session",
        "description": "Start a supervised Live session in this conversation. Requires python3 and aiohttp. Web targets a dedicated development server on loopback. Android requires a disposable running emulator serial and optional absolute APK path (reinstalls on change). Browser opens an isolated Chromium page. Use frame or input with its id to see or operate it, ask the user to take control from Live for forms, then wait. Never ask for secrets. Stop when done. Sessions expire after 30 minutes.",
        "inputSchema": {
            "type": "object",
            "required": ["action"],
            "additionalProperties": false,
            "properties": {
                "action": { "enum": ["create", "list", "stop", "frame", "input"] },
                "kind": { "enum": ["web", "browser", "android"] },
                "title": { "type": "string", "maxLength": 80 },
                "port": { "type": "integer", "minimum": 1024, "maximum": 65535 },
                "serial": { "type": "string", "pattern": "^emulator-[0-9]{4,5}$" },
                "apk": { "type": "string", "maxLength": 4096 },
                "id": { "type": "string" },
                "event": {
                    "type": "object",
                    "properties": {
                        "action": { "enum": ["navigate", "tap", "swipe", "key", "text"] },
                        "url": { "type": "string" },
                        "x": { "type": "integer" },
                        "y": { "type": "integer" },
                        "endX": { "type": "integer" },
                        "endY": { "type": "integer" },
                        "key": { "type": "string" },
                        "text": { "type": "string" }
                    },
                    "required": ["action"]
                }
            }
        }
    }))
}

fn target(args: &Value) -> Result<Value> {
    let kind = text(args, "kind");
    let mut config = json!({ "kind": kind });
    match kind {
        "web"
            if args["port"]
                .as_u64()
                .is_some_and(|p| (1024..=65535).contains(&p)) =>
        {
            config["port"] = args["port"].clone();
        }
        "android" => {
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
        "browser" => {}
        _ => {
            return Err(Error::bad(
                "Choose browser, android or web with a development port.",
            ));
        }
    }
    Ok(config)
}

fn command(config: &Value) -> String {
    // No target or ticket can be interpreted as shell or Python source.
    let script = STANDARD.encode(include_bytes!("live_sessions/connect.py"));
    let data = STANDARD.encode(config.to_string());
    format!(
        "exec python3 -c 'import base64; exec(base64.b64decode(\"{script}\"))' <<'CAIRN_LIVE'\n{data}\nCAIRN_LIVE"
    )
}

pub(crate) async fn workspace(s: &Service, bearer: &str, args: &Value) -> Result<Value> {
    let run = crate::project_workspaces::authorize(s, bearer).await?;
    let chat = text(&run, "chatId");
    let agent = text(&run["snapshot"]["agent"], "id");
    let allowed = std::env::var("CAIRN_LIVE_AGENTS").unwrap_or_default();
    if agent.is_empty() || !allowed.split(',').any(|id| id.trim() == agent) {
        return Err(Error::forbidden("Live is not enabled for this agent."));
    }
    if crate::execution::Sandbox::is_read_only(
        &crate::service::policy(&run["snapshot"]["agent"])["sandbox"],
    ) {
        return Err(Error::forbidden("Live requires a writable execution turn."));
    }

    let action = text(args, "action");
    if matches!(action, "list" | "stop" | "frame" | "input") {
        let response = gateway(&json!({
            "chatId": chat,
            "action": action,
            "id": args["id"],
            "event": args["event"],
        }))
        .await?;
        crate::project_workspaces::authorize(s, bearer).await?;
        return Ok(response);
    }
    if action != "create" {
        return Err(Error::bad("Unknown Live action."));
    }
    let mut config = target(args)?;
    let title = args["title"].as_str().unwrap_or(text(args, "kind"));
    let created = gateway(&json!({
        "action": "create",
        "chatId": chat,
        "kind": config["kind"],
        "title": title,
    }))
    .await?;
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
            let _ = gateway(&json!({
                "action": "stop",
                "chatId": chat,
                "id": created["session"]["id"],
            }))
            .await;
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
        assert_eq!(target(&args).unwrap(), json!({"kind": "web", "port": 5173}));
        let script = command(&json!({"apk": "/untrusted path.apk"}));
        assert!(!script.contains("untrusted"));
        assert!(script.len() < 128 * 1024);
    }
}
