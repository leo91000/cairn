//! Responses API fixtures for native Codex turns and side questions.
use serde_json::{Value, json};
use std::path::Path;

pub fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

pub fn codex_reply(item: &Value) -> String {
    let id = format!("resp_{}", uuid::Uuid::new_v4().simple());
    sse(&[
        json!({ "type": "response.created", "response": { "id": id } }),
        json!({ "type": "response.output_item.done", "item": item }),
        json!({
            "type": "response.completed",
            "response": {
                "id": id,
                "usage": {
                    "input_tokens": 10,
                    "input_tokens_details": null,
                    "output_tokens": 5,
                    "output_tokens_details": null,
                    "total_tokens": 15,
                },
            },
        }),
    ])
}

pub fn codex_message(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "id": format!("msg_{}", uuid::Uuid::new_v4().simple()),
        "content": [{ "type": "output_text", "text": text }],
    })
}

/// A model Codex lists, ranked by its catalog: one whose shell runs through `exec`.
pub fn codex_model(binary: &str, home: &Path) -> String {
    codex_model_at_rank(binary, home, 0)
}

/// Selects a listed model by zero-based rank, falling back to the first.
pub fn codex_model_at_rank(binary: &str, home: &Path, rank: usize) -> String {
    let output = std::process::Command::new(binary)
        .args(["debug", "models"])
        .env("CODEX_HOME", home)
        .output()
        .unwrap();
    let catalog: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut listed = catalog["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|model| model["visibility"] == "list")
        .collect::<Vec<_>>();
    listed.sort_by_key(|model| model["priority"].as_i64());
    listed
        .get(rank)
        .or_else(|| listed.first())
        .expect("Codex lists no model")["slug"]
        .as_str()
        .unwrap()
        .to_owned()
}

pub fn codex_exec(input: &str) -> Value {
    json!({
        "type": "custom_tool_call",
        "id": format!("ctc_{}", uuid::Uuid::new_v4().simple()),
        "call_id": format!("call_{}", uuid::Uuid::new_v4().simple()),
        "namespace": "functions",
        "name": "exec",
        "input": input,
    })
}
