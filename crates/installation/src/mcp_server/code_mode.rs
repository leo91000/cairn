//! A compact MCP surface over the installation's typed operations.
pub use cairn_code_mode::run as worker;

use super::{ToolResult, catalog, model_result, operations, resource_metadata};
use crate::{
    error::{Error, Result},
    service::Service,
    validation::{parse, text},
};
use cairn_code_mode::{Completed, Frame, MAX_FRAME};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::Semaphore,
};

const MAX_CALLS: usize = 64;
const DEADLINE: Duration = Duration::from_secs(30);

/// Execution identity stays in the manager and never enters the JavaScript worker.
#[derive(Clone)]
pub(crate) enum Authorization {
    Public(Vec<String>, Option<String>),
    Installation(String),
}

impl Authorization {
    async fn invoke(&self, s: &Arc<Service>, name: &str, args: Value) -> Result<Value> {
        if matches!(name, "preview_model_comparison" | "start_model_comparison") {
            let caller = match self {
                Self::Public(_, credential) => format!(
                    "public:{}",
                    crate::auth::digest(credential.as_deref().unwrap_or_default())
                ),
                Self::Installation(bearer) => {
                    format!("installation:{}", crate::auth::digest(bearer))
                }
            };
            let key = crate::auth::digest(&format!("{caller}:{name}:{args}"));
            return crate::delegation::comparison_base::preparations::PREPARATION_REQUEST
                .scope(key, Box::pin(self.operation(s, name, args)))
                .await;
        }
        // Keep the nested operation out of the code worker's dispatch future
        // for ordinary calls too, including live authorization rechecks.
        Box::pin(self.operation(s, name, args)).await
    }

    async fn operation(&self, s: &Arc<Service>, name: &str, args: Value) -> Result<Value> {
        match self {
            Self::Public(scopes, credential) => {
                let context =
                    crate::capabilities::ResumeContext::Public(scopes.clone(), credential.clone());
                super::operation(s, context, name, args).await
            }
            Self::Installation(token) => {
                crate::installation_mcp::operation(s, token, name, args).await
            }
        }
    }
}

/// Bounds worker resources independently from agent execution slots.
pub struct CodeMode {
    slots: Semaphore,
    executable: Mutex<Option<PathBuf>>,
}

impl Default for CodeMode {
    fn default() -> Self {
        Self {
            slots: Semaphore::new(8),
            executable: Mutex::new(None),
        }
    }
}

fn exceeds_safe_range(number: &serde_json::Number) -> bool {
    number
        .as_f64()
        .is_some_and(|n| n.abs() > 9_007_199_254_740_991.0)
}

/// Compare a stored value with a checked JS argument in the representation
/// visible to the handler. Legacy rules can store 1.0 or a large numeric ID.
pub(crate) fn rule_value_equals(stored: &Value, expected: &Value) -> bool {
    match (stored, expected) {
        (Value::Number(n), Value::String(s)) if exceeds_safe_range(n) => n.to_string() == *s,
        (Value::Number(a), Value::Number(b)) => !exceeds_safe_range(a) && a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| rule_value_equals(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|other| rule_value_equals(v, other)))
        }
        _ => stored == expected,
    }
}

/// Keep exact large integer IDs across the JavaScript boundary. An unsafe
/// number produced inside JS may already have rounded, so refuse that call.
fn rule_numbers(value: &mut Value, incoming: bool) -> Result<()> {
    match value {
        Value::Array(values) => {
            for item in values {
                rule_numbers(item, incoming)?;
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                rule_numbers(field, incoming)?;
            }
        }
        Value::Number(number) if exceeds_safe_range(number) => {
            if !incoming {
                return Err(Error::bad(
                    "Use a string for numbers outside JavaScript’s safe range.",
                ));
            }
            *value = Value::String(number.to_string());
        }
        _ => {}
    }
    Ok(())
}

/// Reply to a replayed call or a read. None yields control to the action executor.
/// The worker never receives an MCP authorization.
#[async_trait::async_trait]
pub(crate) trait RuleReplay: Send {
    async fn call(&mut self, name: String, args: Value) -> Result<Option<Value>>;
}

impl CodeMode {
    pub(crate) async fn plan_rule(
        &self,
        code: &str,
        mut data: Value,
        replay: &mut dyn RuleReplay,
        patient: bool,
    ) -> Result<()> {
        rule_numbers(&mut data, true)?;
        // Live rules wait for a worker; a trial leaves the pool to them.
        if !patient && self.slots.available_permits() == 0 {
            return Err(Error::too_many_requests(
                "Code workers are busy. Retry shortly.",
            ));
        }

        Box::pin(self.execute(None, code, data, &mut None, Some(replay))).await?;
        Ok(())
    }

    /// Tests run from a harness binary; production uses its current executable.
    #[doc(hidden)]
    pub fn use_worker(&self, executable: PathBuf) {
        *self.executable.lock().unwrap() = Some(executable);
    }

    /// A compiler has no installation identity. Even an explicit cairn.call
    /// request cannot leave the worker through an authorized host operation.
    pub(crate) async fn compile_rule(&self, code: &str) -> Result<Value> {
        match Box::pin(self.execute(None, code, Value::Null, &mut None, None)).await? {
            Completed::Value(value) => Ok(value),
            Completed::Truncated { .. } => Err(Error::bad("Compiled rule is too large.")),
        }
    }

    async fn execute(
        &self,
        host: Option<(&Arc<Service>, &Authorization)>,
        code: &str,
        data: Value,
        denied_scope: &mut Option<String>,
        mut replay: Option<&mut dyn RuleReplay>,
    ) -> Result<Completed> {
        // Admitted events must not fail just because editors or MCP callers
        // currently occupy the pool. At most PARALLEL handlers can queue here.
        let _slot = if replay.is_some() {
            self.slots
                .acquire()
                .await
                .map_err(|_| Error::internal("Worker pool closed."))?
        } else {
            self.slots
                .try_acquire()
                .map_err(|_| Error::too_many_requests("Code workers are busy. Retry shortly."))?
        };
        let executable = self
            .executable
            .lock()
            .unwrap()
            .clone()
            .map_or_else(std::env::current_exe, Ok)?;
        let directory = tempfile::tempdir()?;
        let mut child = Command::new(executable)
            .arg("mcp-code-worker")
            .env_clear()
            .current_dir(directory.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| Error::internal("Code worker input unavailable."))?;
        let mut output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| Error::internal("Code worker output unavailable."))?,
        );
        let names = if host.is_some() {
            operations()
                .iter()
                .map(|op| text(op, "name").to_owned())
                .collect()
        } else {
            Vec::new()
        };

        let execution = async {
            write(
                &mut input,
                &Frame::Start {
                    code: code.to_owned(),
                    input: data,
                    names,
                },
            )
            .await?;
            let mut calls = 0;
            loop {
                match read(&mut output).await? {
                    Frame::Call { name, mut args } => {
                        if let Some(replay) = replay.as_mut() {
                            rule_numbers(&mut args, false)?;
                            let Some(mut value) = replay.call(name, args).await? else {
                                return Ok(Completed::Value(Value::Null));
                            };
                            rule_numbers(&mut value, true)?;
                            write(&mut input, &Frame::Reply { value }).await?;
                            continue;
                        }
                        let Some((s, auth)) = host else {
                            return Err(Error::bad("Rule code cannot call the installation."));
                        };
                        calls += 1;
                        if calls > MAX_CALLS {
                            return Err(Error::too_many_requests(
                                "Code operation limit exceeded (64 calls).",
                            ));
                        }
                        let reply = match auth.invoke(s, &name, args).await {
                            Ok(value) => Frame::Reply { value },
                            Err(error) => {
                                // Only a missing scope asks the client to step up; an
                                // actor refusal (owner-only in the apps) cannot be granted.
                                if let Authorization::Public(granted, _) = auth
                                    && matches!(error.status, 401 | 403)
                                {
                                    let missing = operations()
                                        .iter()
                                        .find(|op| op["name"] == name)
                                        .and_then(|op| {
                                            op["_meta"]["securitySchemes"][0]["scopes"].as_array()
                                        })
                                        .and_then(|scopes| {
                                            scopes.iter().filter_map(Value::as_str).find(|scope| {
                                                !granted
                                                    .iter()
                                                    .any(|grant| grant.as_str() == *scope)
                                            })
                                        })
                                        .map(str::to_owned);
                                    if missing.is_some() {
                                        *denied_scope = missing;
                                    }
                                }
                                Frame::Denied {
                                    message: error.message,
                                    status: error.status,
                                }
                            }
                        };
                        write(&mut input, &reply).await?;
                    }
                    Frame::Done { value } => {
                        return Ok(Completed::Value(value));
                    }
                    Frame::Truncated { value_bytes } => {
                        return Ok(Completed::Truncated { value_bytes });
                    }
                    Frame::Failure { message } => return Err(Error::bad(message)),
                    _ => return Err(Error::bad_gateway("Invalid code worker response.")),
                }
            }
        };
        let deadline = if host.is_some() {
            DEADLINE
        } else {
            Duration::from_secs(3)
        };
        let result = tokio::time::timeout(deadline, execution)
            .await
            .unwrap_or_else(|_| {
                Err(Error::timeout(format!(
                    "Code deadline exceeded ({} seconds).",
                    deadline.as_secs()
                )))
            });
        // Normal completion, failure and timeout all reap the worker. Dropping a
        // cancelled HTTP request also kills it through kill_on_drop.
        let _ = child.kill().await;
        let _ = child.wait().await;
        result
    }
}

async fn write(input: &mut tokio::process::ChildStdin, frame: &Frame) -> Result<()> {
    let mut bytes = serde_json::to_vec(frame)?;
    if bytes.len() > MAX_FRAME {
        return Err(Error::too_large(
            "Code operation data exceeds 8 MiB. Use bounded pages.",
        ));
    }
    bytes.push(b'\n');
    input.write_all(&bytes).await?;
    Ok(())
}

async fn read(output: impl tokio::io::AsyncBufRead + Unpin) -> Result<Frame> {
    let mut bytes = Vec::new();
    output
        .take(MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .await?;
    // The extra byte allowed by take is reserved for the delimiter.
    if bytes.pop() != Some(b'\n') {
        return Err(Error::bad_gateway(
            "Code worker stopped or exceeded its resource limits.",
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::bad_gateway("Invalid code worker frame."))
}

fn search(run: Option<&Value>, args: &Value) -> Value {
    let words: Vec<_> = text(args, "query")
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let selected = args["names"].as_array().unwrap();
    let matches: Vec<_> = operations()
        .iter()
        .filter(|tool| run.is_none_or(|run| crate::installation_mcp::allowed_in_turn(run, tool)))
        .filter(|tool| {
            let content =
                format!("{} {}", text(tool, "name"), text(tool, "description")).to_lowercase();
            (selected.is_empty() || selected.contains(&tool["name"]))
                && words.iter().all(|word| content.contains(word))
        })
        .collect();

    let offset = args["offset"].as_u64().unwrap() as usize;
    let limit = args["limit"].as_u64().unwrap() as usize;
    let page: Vec<_> = matches
        .iter()
        .skip(offset)
        .take(limit)
        .map(|&tool| {
            if args["detail"] == "schema" {
                let mut schema = tool.clone();
                if let Some(run) = run {
                    crate::installation_mcp::describe(run, &mut schema);
                }
                return schema;
            }

            let mut result = json!({
                "name": tool["name"],
                "description": tool["description"],
                "annotations": tool["annotations"],
            });
            if run.is_none()
                && let Some(meta) = tool.get("_meta")
            {
                result["_meta"] = meta.clone();
            }
            result
        })
        .collect();

    let next = offset + page.len();
    json!({
        "operations": page,
        "nextOffset": (next < matches.len()).then_some(next),
        "hasMore": next < matches.len(),
    })
}

pub(crate) async fn call(
    s: &Arc<Service>,
    auth: Authorization,
    name: &str,
    args: Value,
) -> Result<Value> {
    if !catalog().iter().any(|tool| tool["name"] == name) {
        return Err(Error::not_found(
            "Unknown tool. Discover operations with search and call them through execute.",
        ));
    }
    let mut denied_scope = None;
    let operation = async {
        let args = parse(&format!("mcp:{name}"), args)?;
        match name {
            "search" => {
                let run = match &auth {
                    Authorization::Public(..) => None,
                    Authorization::Installation(token) => {
                        Some(crate::installation_mcp::authorize(s, token).await?)
                    }
                };
                Ok(Completed::Value(search(run.as_ref(), &args)))
            }
            "execute" => {
                s.code_mode
                    .execute(
                        Some((s, &auth)),
                        text(&args, "code"),
                        args["input"].clone(),
                        &mut denied_scope,
                        None,
                    )
                    .await
            }
            _ => unreachable!(),
        }
    }
    .await;
    let mut result = match operation {
        Ok(Completed::Value(value)) => {
            ToolResult::success(value.to_string(), json!({ "result": value }))
        }
        Ok(Completed::Truncated { value_bytes }) => {
            return Ok(model_result::omitted_value(value_bytes));
        }
        Err(error) => ToolResult::failure(&error.message),
    };
    if result.is_error
        && let Some(scope) = denied_scope
    {
        result.meta = Some(json!({
            "mcp/www_authenticate": format!(
                "Bearer error=\"insufficient_scope\", scope=\"{scope}\", resource_metadata=\"{}\"", resource_metadata(s).await
            ),
        }));
    }
    Ok(serde_json::to_value(result)?)
}

#[tokio::test]
async fn worker_frame_limit_excludes_the_line_delimiter() {
    let mut bytes = br#"{"type":"call","name":"example","args":{}}"#.to_vec();
    bytes.resize(MAX_FRAME, b' ');
    bytes.push(b'\n');
    assert!(matches!(
        read(bytes.as_slice()).await,
        Ok(Frame::Call { .. })
    ));

    bytes[MAX_FRAME] = b' ';
    bytes.push(b'\n');
    assert!(read(bytes.as_slice()).await.is_err());
}

#[test]
fn search_keeps_execution_defaults_out_of_public_and_other_agents_schemas() {
    let mut args = json!({
        "query": "",
        "names": ["create_chat"],
        "offset": 0,
        "limit": 1,
        "detail": "schema",
    });
    let public = search(None, &args);
    assert!(public["operations"][0]["_meta"].is_object());

    for agent in ["first", "second"] {
        let run = json!({ "snapshot": { "agent": { "id": agent } } });
        let result = search(Some(&run), &args);
        let tool = &result["operations"][0];
        assert_eq!(
            tool["inputSchema"]["properties"]["agentId"]["default"],
            agent
        );
        assert!(tool.get("_meta").is_none());
    }
    assert_eq!(search(None, &args), public);

    args["detail"] = json!("summary");
    let summary = search(Some(&json!({})), &args);
    let tool = &summary["operations"][0];
    assert!(tool.get("_meta").is_none());
    assert!(tool.get("inputSchema").is_none());
}
