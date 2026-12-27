//! Consolidated coding-agent CLI integration and qualification test binary.
#[path = "common/claude_model.rs"]
mod claude_model;
#[path = "common/codex_model.rs"]
mod codex_model;
mod common;

mod antigravity;
mod claude;
mod codex;
mod native_codex;
mod native_plan_turns;
mod native_side_questions;
mod opencode;

use serde_json::Value;
use tokio::{sync::mpsc, task::JoinHandle};

fn turn_events() -> (mpsc::Sender<Value>, JoinHandle<Vec<Value>>) {
    let (tx, mut rx) = mpsc::channel(256);
    let events = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    });
    (tx, events)
}
