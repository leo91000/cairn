//! ACP v1 over stdio. Launch configuration and execution policy belong to the
//! calling adapter. The client mediates JSON-RPC requests and session lifecycle.
use crate::{
    error::{Error, Result},
    rpc::jsonrpc::{self, Frame, Message as Wire},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    future::Future,
    path::Path,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::{AbortHandle, JoinHandle},
};

pub(super) const CLOSED_BEFORE_REPLY: &str = "The ACP agent closed before responding.";
const MAX_LINE: u64 = 16_000_000;
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const SESSION_ID_MISMATCH: &str = "acp_session_identity_mismatch";

pub(super) type RequestResult = std::result::Result<Value, jsonrpc::ErrorObject>;

type RequestFuture = Pin<Box<dyn Future<Output = RequestResult> + Send>>;

type RequestHandler = Box<dyn FnMut(String, Value) -> RequestFuture + Send>;

pub(super) struct PreparedRequest {
    id: u64,
    frame: Vec<u8>,
}

pub(super) enum Message {
    Reply {
        id: u64,
        result: RequestResult,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Update {
        session_id: String,
        update: Value,
        metadata: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

pub(super) struct Client<W> {
    output: Option<W>,
    write_incomplete: bool,
    input: mpsc::Receiver<Result<Message>>,
    reader: JoinHandle<()>,
    next_id: u64,
    invalidated: Arc<AtomicBool>,
    capabilities: Value,
    handle_request: RequestHandler,
}

struct Exchange {
    invalidated: Arc<AtomicBool>,
    reader: AbortHandle,
    finished: bool,
}

#[derive(Serialize)]
struct MethodFrame<'a> {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    method: &'a str,
    #[serde(skip_serializing_if = "Value::is_null")]
    params: Value,
}

impl Drop for Exchange {
    fn drop(&mut self) {
        if !self.finished {
            self.invalidated.store(true, Ordering::Release);
            self.reader.abort();
        }
    }
}

impl<W: AsyncWrite + Unpin> Client<W> {
    pub fn new<F>(
        output: W,
        input: impl AsyncRead + Unpin + Send + 'static,
        mut handle_request: impl FnMut(String, Value) -> F + Send + 'static,
    ) -> Self
    where
        F: Future<Output = RequestResult> + Send + 'static,
    {
        let (sender, receiver) = mpsc::channel(64);
        // Keep partial lines even when the caller alternates between its own inbox
        // and protocol traffic. Bound each frame and the queue independently.
        let reader = tokio::spawn(async move {
            let mut input = BufReader::new(input);
            loop {
                let mut line = Vec::new();
                let message = match (&mut input)
                    .take(MAX_LINE + 1)
                    .read_until(b'\n', &mut line)
                    .await
                {
                    Ok(0) => break,
                    Ok(size) if size as u64 > MAX_LINE => Err(Error::bad_gateway(
                        "ACP output exceeded the supported limit.",
                    )),
                    Ok(_) if line.iter().all(u8::is_ascii_whitespace) => continue,
                    Ok(_) => serde_json::from_slice(&line)
                        .map_err(|_| invalid_message())
                        .and_then(decode),
                    Err(error) => Err(error.into()),
                };
                let failed = message.is_err();
                if sender.send(message).await.is_err() || failed {
                    break;
                }
            }
        });
        Self {
            output: Some(output),
            write_incomplete: false,
            input: receiver,
            reader,
            next_id: 0,
            invalidated: Arc::new(AtomicBool::new(false)),
            capabilities: Value::Null,
            handle_request: Box::new(move |method, params| {
                Box::pin(handle_request(method, params))
            }),
        }
    }

    pub async fn initialize(&mut self, client_capabilities: &Value) -> Result<Value> {
        let result = self
            .call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientInfo": {
                        "name": "cairn",
                        "title": "Cairn",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "clientCapabilities": client_capabilities,
                }),
            )
            .await?;
        if result["protocolVersion"] != 1 {
            return Err(Error::bad_gateway(
                "The agent does not support ACP version 1.",
            ));
        }
        self.capabilities = result["agentCapabilities"].clone();
        Ok(result)
    }

    /// Opens a new session or explicitly reopens the requested native session.
    /// An error from resume is returned without creating a different session.
    pub async fn open(
        &mut self,
        cwd: &Path,
        id: Option<&str>,
        mcp_servers: Value,
        mut on_event: impl FnMut(Message) + Send,
    ) -> Result<Value> {
        let mut params = json!({
            "cwd": cwd,
            "mcpServers": mcp_servers,
        });
        let Some(id) = id else {
            let opened = self
                .call_with_events("session/new", params, SETUP_TIMEOUT, on_event)
                .await?
                .map_err(|error| method_failure("session/new", &error))?;
            if !opened["sessionId"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
            {
                return Err(invalid_message());
            }
            return Ok(opened);
        };
        params["sessionId"] = id.into();
        let method = if self.capabilities["sessionCapabilities"]["resume"].is_object() {
            "session/resume"
        } else if self.capabilities["loadSession"] == true {
            "session/load"
        } else {
            return Err(Error::bad_gateway(
                "This ACP agent cannot reopen a saved session.",
            ));
        };
        let opened = self
            .call_with_events(method, params.clone(), SETUP_TIMEOUT, &mut on_event)
            .await?;
        let mut result = match opened {
            // Some agents report a failed native lookup as an internal error
            // from resume. Load confirms the outcome for the same ID.
            Err(error)
                if method == "session/resume"
                    && self.capabilities["loadSession"] == true
                    && matches!(error.code, -32601 | -32603)
                    && !native_disk_failure(&error) =>
            {
                self.call_with_events("session/load", params, SETUP_TIMEOUT, on_event)
                    .await?
                    .map_err(|error| method_failure("session/load", &error))?
            }
            opened => opened.map_err(|error| method_failure(method, &error))?,
        };
        // Older agents omit the ID when reopening the session.
        if result.is_null() {
            result = json!({});
        }
        let fields = result.as_object_mut().ok_or_else(invalid_message)?;
        if let Some(returned) = fields.get("sessionId") {
            if returned.as_str() != Some(id) {
                return Err(Error::coded(
                    502,
                    SESSION_ID_MISMATCH,
                    "The ACP agent returned a different session identity.",
                ));
            }
        } else {
            fields.insert("sessionId".into(), id.into());
        }
        Ok(result)
    }

    pub fn prompt_capabilities(&self) -> &Value {
        &self.capabilities["promptCapabilities"]
    }

    /// Fork only in a disposable agent store. The new session can persist
    /// even after the connection closes. Older agents reopen the private copy.
    pub async fn fork_or_resume_copy(&mut self, cwd: &Path, id: &str) -> Result<Value> {
        if self.capabilities["sessionCapabilities"]["fork"].is_object() {
            let params = json!({
                "cwd": cwd,
                "sessionId": id,
                "mcpServers": [],
            });
            match self.call("session/fork", params).await {
                Err(error) if error.code.as_deref() == Some("acp_-32601") => {}
                Err(error) => return Err(error),
                Ok(session) => {
                    if session["sessionId"]
                        .as_str()
                        .is_none_or(|fork| fork.is_empty() || fork == id)
                    {
                        return Err(invalid_message());
                    }
                    return Ok(session);
                }
            }
        }
        self.open(cwd, Some(id), json!([]), |_| {}).await
    }

    pub fn prepare_prompt(
        &mut self,
        session_id: &str,
        content: Vec<Value>,
    ) -> Result<PreparedRequest> {
        let mut params = json!({ "sessionId": session_id });
        params["prompt"] = Value::Array(content);
        self.prepare_request("session/prompt", params)
    }

    pub async fn dispatch(&mut self, request: PreparedRequest) -> Result<u64> {
        self.write(&request.frame).await?;
        Ok(request.id)
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.call_observing(method, params, |_| {}).await
    }

    pub async fn call_observing(
        &mut self,
        method: &str,
        params: Value,
        on_event: impl FnMut(Message) + Send,
    ) -> Result<Value> {
        self.call_with_events(method, params, SETUP_TIMEOUT, on_event)
            .await?
            .map_err(|error| method_failure(method, &error))
    }

    /// Run an exclusive exchange and deliver its updates and notifications.
    /// Dropping an incomplete exchange retires the stream. Streaming callers
    /// can prepare individual requests and match their replies by ID instead.
    pub async fn call_with_events(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        mut on_event: impl FnMut(Message) + Send,
    ) -> Result<RequestResult> {
        self.require_output()?;
        let request = self.prepare_request(method, params)?;
        let mut exchange = self.exchange();
        let result = tokio::time::timeout(timeout, async {
            let expected = self.dispatch(request).await?;
            while let Some(message) = self.receive().await? {
                match message {
                    Message::Reply { id, result } if id == expected => return Ok(result),
                    Message::Reply { .. } => return Err(invalid_message()),
                    Message::Request { id, method, params } => {
                        self.respond(id, method, params).await?;
                    }
                    event @ (Message::Update { .. } | Message::Notification { .. }) => {
                        on_event(event);
                    }
                }
            }
            Err(Error::bad_gateway(CLOSED_BEFORE_REPLY))
        })
        .await;
        match result {
            Ok(Ok(reply)) => {
                exchange.finished = true;
                Ok(reply)
            }
            Ok(Err(error)) => Err(error),
            Err(_) => Err(Error::unavailable(format!("ACP {method} timed out."))),
        }
    }

    pub fn prepare_request(&mut self, method: &str, params: Value) -> Result<PreparedRequest> {
        self.next_id += 1;
        let id = self.next_id;
        let frame = encode_method(method, Some(id), params)?;
        Ok(PreparedRequest { id, frame })
    }

    pub async fn cancel(&mut self, session_id: &str) -> Result<()> {
        self.notify("session/cancel", json!({ "sessionId": session_id }))
            .await
    }

    pub async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(&encode_method(method, None, params)?).await
    }

    pub async fn respond(&mut self, id: Value, method: String, params: Value) -> Result<()> {
        let result = (self.handle_request)(method, params).await;
        self.reply(id, result).await
    }

    pub async fn reply(&mut self, id: Value, result: RequestResult) -> Result<()> {
        let response = match result {
            Ok(result) => Wire::Result { id, result },
            Err(error) => Wire::Error { id, error },
        };
        self.write(&encode(&Frame::strict(response))?).await
    }

    pub async fn receive(&mut self) -> Result<Option<Message>> {
        self.require_connection()?;
        self.input.recv().await.transpose()
    }

    /// Release the writer without interrupting the reader.
    pub fn close_output(&mut self) {
        self.output = None;
    }

    async fn write(&mut self, frame: &[u8]) -> Result<()> {
        self.require_output()?;
        // A failed or interrupted write can leave a partial frame. Keep the
        // receive half available for requests already dispatched.
        self.write_incomplete = true;
        let output = self
            .output
            .as_mut()
            .expect("require_output checked the writer");
        output.write_all(frame).await?;
        output.flush().await?;
        self.write_incomplete = false;
        Ok(())
    }

    fn exchange(&self) -> Exchange {
        Exchange {
            invalidated: self.invalidated.clone(),
            reader: self.reader.abort_handle(),
            finished: false,
        }
    }

    fn require_connection(&self) -> Result<()> {
        if self.invalidated.load(Ordering::Acquire) {
            return Err(Error::unavailable(
                "The ACP connection closed after an incomplete exchange.",
            ));
        }
        Ok(())
    }

    fn require_output(&self) -> Result<()> {
        self.require_connection()?;
        if self.output.is_none() {
            return Err(Error::unavailable("The ACP connection closed for writes."));
        }
        if self.write_incomplete {
            return Err(Error::unavailable(
                "The ACP connection closed for writes after an incomplete frame.",
            ));
        }
        Ok(())
    }
}

fn encode_method(method: &str, id: Option<u64>, params: Value) -> Result<Vec<u8>> {
    if !(params.is_null() || params.is_object() || params.is_array()) {
        return Err(Error::bad(
            "ACP method parameters must be an object or array.",
        ));
    }
    encode(&MethodFrame {
        jsonrpc: jsonrpc::VERSION,
        id,
        method,
        params,
    })
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut data = serde_json::to_vec(value)?;
    if data.len() as u64 >= MAX_LINE {
        return Err(Error::bad("ACP input exceeded the supported limit."));
    }
    data.push(b'\n');
    Ok(data)
}

impl<W> Drop for Client<W> {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

fn invalid_message() -> Error {
    Error::bad_gateway("The agent returned an invalid ACP message.")
}

pub(super) fn native_disk_failure(error: &jsonrpc::ErrorObject) -> bool {
    std::env::var_os(crate::run_output::NATIVE_ATTEMPT_ENV).is_some()
        && crate::run_output::reports_disk_error(&error.message, true, true)
}

fn method_failure(method: &str, error: &jsonrpc::ErrorObject) -> Error {
    if native_disk_failure(error) {
        return Error::coded(
            409,
            crate::run_output::NATIVE_DISK_FAILURE_CODE,
            "The native agent reported a local disk error (ENOSPC or EDQUOT).",
        );
    }
    let code = error.code;
    Error::coded(
        502,
        format!("acp_{code}"),
        format!("ACP {method} failed (error {code})."),
    )
}

fn decode(mut value: Value) -> Result<Message> {
    if value["jsonrpc"] != jsonrpc::VERSION {
        return Err(invalid_message());
    }
    if let Some(method) = value.get("method") {
        let method = method
            .as_str()
            .filter(|method| !method.is_empty())
            .ok_or_else(invalid_message)?;
        if value.get("result").is_some() || value.get("error").is_some() {
            return Err(invalid_message());
        }
        if let Some(id) = value.get("id") {
            if !(id.is_i64() || id.is_u64() || id.is_string()) {
                return Err(invalid_message());
            }
            return Ok(Message::Request {
                id: id.clone(),
                method: method.into(),
                params: value["params"].take(),
            });
        }
        if method == "session/update" {
            let params = value
                .get_mut("params")
                .and_then(Value::as_object_mut)
                .ok_or_else(invalid_message)?;
            let update = params.remove("update").ok_or_else(invalid_message)?;
            if !update["sessionUpdate"]
                .as_str()
                .is_some_and(|kind| !kind.is_empty())
            {
                return Err(invalid_message());
            }
            return Ok(Message::Update {
                session_id: params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(invalid_message)?
                    .into(),
                update,
                metadata: params.remove("_meta").unwrap_or_default(),
            });
        }
        return Ok(Message::Notification {
            method: method.into(),
            params: value["params"].take(),
        });
    }
    let id = value["id"].as_u64().ok_or_else(invalid_message)?;
    let result = match (value.get("result"), value.get("error")) {
        (Some(_), None) => Ok(value["result"].take()),
        (None, Some(_)) => {
            Err(serde_json::from_value(value["error"].take()).map_err(|_| invalid_message())?)
        }
        _ => return Err(invalid_message()),
    };
    Ok(Message::Reply { id, result })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn forks_only_accept_distinct_ids_and_fall_back_only_for_missing_methods() {
        for (reply, expected) in [
            (json!({ "result": { "sessionId": "branch" } }), Ok("branch")),
            (
                json!({ "result": { "sessionId": "source" } }),
                Err(invalid_message()),
            ),
            (json!({ "result": {} }), Err(invalid_message())),
            (
                json!({ "error": { "code": -32601, "message": "missing" } }),
                Ok("source"),
            ),
            (
                json!({ "error": { "code": -32603, "message": "failed" } }),
                Err(Error::coded(
                    502,
                    "acp_-32603",
                    "ACP session/fork failed (error -32603).",
                )),
            ),
        ] {
            let (output, agent_input) = tokio::io::duplex(4096);
            let (input, mut agent_output) = tokio::io::duplex(4096);
            let mut client = Client::new(output, input, |_, _| async { unreachable!() });
            client.capabilities = json!({ "sessionCapabilities": { "fork": {}, "resume": {} } });
            let agent = async {
                let mut lines = BufReader::new(agent_input).lines();
                for method in ["session/fork", "session/resume"] {
                    let request: Value =
                        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                    assert_eq!(request["method"], method);
                    assert_eq!(request["params"]["sessionId"], "source");
                    assert_eq!(request["params"]["mcpServers"], json!([]));
                    let mut frame = json!({ "jsonrpc": "2.0", "id": request["id"] });
                    if method == "session/fork" {
                        crate::store::merge(&mut frame, &reply);
                    } else {
                        frame["result"] = json!({ "sessionId": "source" });
                    }
                    agent_output
                        .write_all(format!("{frame}\n").as_bytes())
                        .await
                        .unwrap();
                    if !matches!(expected, Ok("source")) {
                        break;
                    }
                }
                assert!(lines.next_line().await.unwrap().is_none());
            };
            let fork = async {
                let result = client
                    .fork_or_resume_copy(Path::new("/private"), "source")
                    .await;
                client.close_output();
                result
            };
            let ((), result) = tokio::join!(agent, fork);
            match expected {
                Ok(id) => assert_eq!(result.unwrap()["sessionId"], id),
                Err(expected) => {
                    let error = result.unwrap_err();
                    assert_eq!(error.status, expected.status);
                    assert_eq!(error.code, expected.code);
                    assert_eq!(error.message, expected.message);
                }
            }
        }
    }

    async fn reopen(result: Value) -> Result<Value> {
        let (client, agent) = tokio::io::duplex(16 * 1024);
        let (input, output) = tokio::io::split(client);
        let (agent_input, mut agent_output) = tokio::io::split(agent);
        let mut lines = BufReader::new(agent_input).lines();
        let servers = json!([{
            "name": "workspace",
            "command": "/bin/workspace-mcp",
            "args": [],
            "env": [],
        }]);
        let mut client = Client::new(output, input, |method, params| async move {
            assert_eq!(method, "session/request_permission");
            assert_eq!(params["options"][0]["optionId"], "reject");
            Ok(json!({ "outcome": { "outcome": "selected", "optionId": "reject" } }))
        });
        let test_agent = async {
            let request: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(request["method"], "initialize");
            assert_eq!(request["params"]["clientCapabilities"]["terminal"], true);
            let reply = json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": { "loadSession": true, "_meta": { "fixture/example": true } },
                    "authMethods": [{ "id": "fixture", "name": "Fixture" }],
                    "agentInfo": { "name": "fixture-agent" },
                    "_meta": { "fixture/edition": "local" },
                },
            });
            agent_output
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();

            let request: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(request["method"], "session/load");
            assert_eq!(request["params"]["sessionId"], "saved-session");
            assert_eq!(request["params"]["mcpServers"], servers);
            let history = json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "saved-session",
                    "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Earlier answer" } },
                    "_meta": { "fixture/replayCursor": "earlier" },
                },
            });
            let extension = json!({
                "jsonrpc": "2.0",
                "method": "_fixture/notice",
                "params": { "received": true },
            });
            agent_output
                .write_all(format!("{history}\n{extension}\n").as_bytes())
                .await
                .unwrap();
            let permission = json!({
                "jsonrpc": "2.0",
                "id": "permission",
                "method": "session/request_permission",
                "params": {
                    "sessionId": "saved-session",
                    "toolCall": { "toolCallId": "probe" },
                    "options": [{ "optionId": "reject", "kind": "reject_once" }],
                },
            });
            agent_output
                .write_all(format!("{permission}\n").as_bytes())
                .await
                .unwrap();
            let decision: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(decision["id"], "permission");
            assert_eq!(decision["result"]["outcome"]["optionId"], "reject");
            let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": result });
            agent_output
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
            let notice: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(notice["method"], "_fixture/seen");
            assert_eq!(notice["params"], json!({ "count": 2 }));
            assert!(notice.get("id").is_none());
            let request: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(request["method"], "_fixture/example");
            let rejection = json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "error": { "code": -32001, "message": "Fixture rejected", "data": { "retry": false } },
            });
            agent_output
                .write_all(format!("{rejection}\n").as_bytes())
                .await
                .unwrap();
        };
        let attached = async {
            let initialized = client
                .initialize(&json!({ "terminal": true }))
                .await
                .unwrap();
            assert_eq!(
                initialized["agentCapabilities"]["_meta"]["fixture/example"],
                true
            );
            assert_eq!(initialized["authMethods"][0]["id"], "fixture");
            assert_eq!(initialized["agentInfo"]["name"], "fixture-agent");
            assert_eq!(initialized["_meta"]["fixture/edition"], "local");
            let mut events = Vec::new();
            let result = client
                .open(
                    Path::new("/project"),
                    Some("saved-session"),
                    servers.clone(),
                    |event| events.push(event),
                )
                .await;
            assert!(matches!(
                events.as_slice(),
                [Message::Update { session_id, update, metadata }, Message::Notification { method, params }]
                    if session_id == "saved-session"
                        && update["content"]["text"] == "Earlier answer"
                        && metadata["fixture/replayCursor"] == "earlier"
                        && method == "_fixture/notice"
                        && params["received"] == true
            ));
            client
                .notify("_fixture/seen", json!({ "count": events.len() }))
                .await
                .unwrap();
            let rejection = client
                .call_with_events("_fixture/example", json!({}), SETUP_TIMEOUT, |_| {})
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(rejection.code, -32001);
            assert_eq!(rejection.message, "Fixture rejected");
            assert_eq!(rejection.data, Some(json!({ "retry": false })));
            result
        };
        let ((), session) = tokio::join!(test_agent, attached);
        session
    }

    #[tokio::test]
    async fn reopens_a_session_and_passes_mcp_servers_to_an_independent_agent() {
        assert_eq!(
            reopen(json!({})).await.unwrap()["sessionId"],
            "saved-session"
        );
        assert_eq!(
            reopen(Value::Null).await.unwrap()["sessionId"],
            "saved-session"
        );
    }

    #[tokio::test]
    async fn rejects_malformed_session_reopen_results() {
        for result in [json!([]), json!("invalid"), json!(true), json!(1)] {
            assert_eq!(
                reopen(result).await.unwrap_err().message,
                invalid_message().message
            );
        }
    }

    #[tokio::test]
    async fn rejects_a_different_identity_when_reopening_a_saved_session() {
        for id in [json!("other-session"), json!(null), json!(9)] {
            let error = reopen(json!({ "sessionId": id })).await.unwrap_err();
            assert_eq!(error.code.as_deref(), Some(SESSION_ID_MISMATCH));
        }
    }

    #[tokio::test]
    async fn a_streaming_caller_can_match_prompt_and_custom_replies_by_id() {
        let (client_io, agent_io) = tokio::io::duplex(8192);
        let (input, output) = tokio::io::split(client_io);
        let (agent_input, mut agent_output) = tokio::io::split(agent_io);
        let mut lines = BufReader::new(agent_input).lines();
        let agent = async {
            for (method, result) in [
                ("session/prompt", json!({ "stopReason": "end_turn" })),
                ("_fixture/detail", json!({ "active": true })),
            ] {
                let request: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(request["method"], method);
                if method == "_fixture/detail" {
                    assert!(request.get("params").is_none());
                }
                let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": result });
                agent_output
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
            let notice: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(notice["method"], "_fixture/notice");
            assert!(notice.get("params").is_none() && notice.get("id").is_none());
        };
        let streaming = async {
            let mut client = Client::new(output, input, |_, _| async { Ok(Value::Null) });
            let prompt = client
                .prepare_prompt(
                    "saved-session",
                    vec![json!({ "type": "text", "text": "Work" })],
                )
                .unwrap();
            let prompt = client.dispatch(prompt).await.unwrap();
            let extension = client
                .prepare_request("_fixture/detail", Value::Null)
                .unwrap();
            let extension = client.dispatch(extension).await.unwrap();
            assert_ne!(prompt, extension);
            for expected in [prompt, extension] {
                assert!(
                    matches!(client.receive().await.unwrap(), Some(Message::Reply { id, result: Ok(_) }) if id == expected)
                );
            }
            client.notify("_fixture/notice", Value::Null).await.unwrap();
        };
        tokio::join!(agent, streaming);
    }

    #[tokio::test]
    async fn a_new_session_reply_must_supply_a_nonempty_string_identity() {
        for result in [
            Value::Null,
            json!({}),
            json!({ "sessionId": 7 }),
            json!({ "sessionId": "" }),
        ] {
            let (client_io, agent_io) = tokio::io::duplex(8192);
            let (input, output) = tokio::io::split(client_io);
            let (agent_input, mut agent_output) = tokio::io::split(agent_io);
            let mut lines = BufReader::new(agent_input).lines();
            let agent = async {
                let request: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(request["method"], "session/new");
                let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": result });
                agent_output
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            };
            let mut client = Client::new(output, input, |_, _| async { Ok(Value::Null) });
            let ((), opened) = tokio::join!(
                agent,
                client.open(Path::new("/project"), None, json!([]), |_| {})
            );
            assert_eq!(opened.unwrap_err().message, invalid_message().message);
        }
    }

    #[test]
    fn rejects_messages_with_mixed_roles_and_invalid_request_ids() {
        for frame in [
            json!({ "jsonrpc": "2.0", "id": false, "method": "_fixture/notice" }),
            json!({ "jsonrpc": "2.0", "id": 1, "method": [], "result": {} }),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "_fixture/notice", "result": {} }),
        ] {
            assert!(decode(frame).is_err());
        }
    }

    #[tokio::test]
    async fn closing_output_signals_eof_and_keeps_the_reader_alive() {
        let (output, mut agent_input) = tokio::io::duplex(8192);
        let (input, mut agent_output) = tokio::io::duplex(8192);
        let mut client = Client::new(output, input, |_, _| async { Ok(Value::Null) });

        client.close_output();
        let eof = tokio::time::timeout(Duration::from_secs(5), agent_input.read_u8())
            .await
            .expect("the agent saw EOF");
        assert_eq!(eof.unwrap_err().kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(client.cancel("saved-session").await.is_err());

        let frame = json!({ "jsonrpc": "2.0", "method": "_fixture/notice" });
        agent_output
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
        drop(agent_output);
        assert!(matches!(
            client.receive().await.unwrap(),
            Some(Message::Notification { method, .. }) if method == "_fixture/notice"
        ));
    }

    #[tokio::test]
    async fn a_broken_write_keeps_replies_for_previously_dispatched_requests() {
        let (output, agent_input) = tokio::io::duplex(8192);
        let (input, mut agent_output) = tokio::io::duplex(8192);
        let mut client = Client::new(output, input, |_, _| async { Ok(Value::Null) });
        let prompt = client
            .prepare_prompt(
                "saved-session",
                vec![json!({ "type": "text", "text": "Work" })],
            )
            .unwrap();
        let id = client.dispatch(prompt).await.unwrap();
        drop(agent_input);

        assert!(client.cancel("saved-session").await.is_err());
        let error = client
            .call("_fixture/detail", Value::Null)
            .await
            .unwrap_err();
        assert!(error.message.contains("closed for writes"));

        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } });
        agent_output
            .write_all(format!("{reply}\n").as_bytes())
            .await
            .unwrap();
        assert!(matches!(
            client.receive().await.unwrap(),
            Some(Message::Reply { id: reply_id, result: Ok(result) })
                if reply_id == id && result["stopReason"] == "end_turn"
        ));
    }

    #[tokio::test]
    async fn an_incomplete_exchange_retires_the_stream_before_the_late_reply() {
        for external in [false, true] {
            let (client_io, agent_io) = tokio::io::duplex(8192);
            let (input, output) = tokio::io::split(client_io);
            let (agent_input, mut agent_output) = tokio::io::split(agent_io);
            let mut lines = BufReader::new(agent_input).lines();
            let (seen, first_request_seen) = tokio::sync::oneshot::channel();
            let (timed_out, request_timed_out) = tokio::sync::oneshot::channel();
            let (late, peer_sent_late) = tokio::sync::oneshot::channel();
            let agent = async {
                let first: Value =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(first["method"], "_fixture/slow");
                seen.send(()).unwrap();
                request_timed_out.await.unwrap();
                let reply = json!({ "jsonrpc": "2.0", "id": first["id"], "result": {} });
                agent_output
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                late.send(()).unwrap();
                assert!(lines.next_line().await.unwrap().is_none());
            };
            let exchange = async {
                let mut client = Client::new(output, input, |_, _| async { Ok(Value::Null) });
                if external {
                    let request =
                        client.call_with_events("_fixture/slow", json!({}), SETUP_TIMEOUT, |_| {});
                    tokio::pin!(request);
                    tokio::select! {
                        result = &mut request => panic!("the exchange completed before cancellation: {result:?}"),
                        started = first_request_seen => started.unwrap(),
                    }
                } else {
                    let error = client
                        .call_with_events(
                            "_fixture/slow",
                            json!({}),
                            Duration::from_millis(10),
                            |_| {},
                        )
                        .await
                        .unwrap_err();
                    assert!(error.message.contains("timed out"));
                }
                timed_out.send(()).unwrap();
                peer_sent_late.await.unwrap();
                let error = client.call("_fixture/next", json!({})).await.unwrap_err();
                assert!(
                    error
                        .message
                        .contains("connection closed after an incomplete exchange")
                );
            };
            tokio::join!(agent, exchange);
        }
    }
}
