//! Consolidated coding-agent CLI integration and qualification test binary.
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
