// A Windows build contains a node, and shares its sources with the manager and
// the Linux backends. What only those reach would otherwise need its own gate.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

pub mod accounts;
pub(crate) mod admission_priority;
pub(crate) mod agent_access;
mod agent_administration;
pub mod agent_avatars;
pub mod agent_grants;
mod agent_merge;

pub(crate) use cairn_installation_core::agent_plan;

pub mod api;
pub mod artifacts;
pub mod attachments;

pub use cairn_installation_core::auth;

pub(crate) mod authorization;
pub(crate) mod backend_migration;
pub mod background_jobs;
pub mod browser_profiles;
pub mod build_cache;
pub(crate) mod capabilities;
mod chat_inbox;
pub(crate) mod chat_plan_settings;
pub mod chat_titles;
pub mod chats;
pub mod coding_agent;
pub(crate) mod coding_agent_configuration;

pub use coding_agent::{
    antigravity_runtime as antigravity, claude_process, claude_session as claude,
    codex_process as chat_process, opencode_runtime as opencode,
};
pub(crate) use coding_agent::{codex_background, codex_login};

pub mod config;

pub use cairn_installation_core::context_usage;

pub mod conversation_deletion;
pub mod conversation_lifecycle;
mod conversation_sharing;
pub(crate) mod conversation_writers;
pub mod delegation;
pub mod direct;
pub mod environment_expiration;

pub use cairn_installation_core::error;

pub mod execution;

pub use cairn_installation_core::file_lock;

pub mod guest;
#[cfg(unix)]
mod host;
pub mod http;
mod installation_mcp;
#[cfg(all(unix, not(target_os = "linux")))]
mod linux_abi;
pub mod live;
mod live_sessions;
pub mod mcp_client;
pub mod mcp_oauth;
pub mod mcp_server;
pub mod mcps;
pub mod memberships;
pub mod microvm;
pub mod models;
pub mod native;
pub mod network;
pub mod nodes;
pub mod notifications;
pub mod outcome;

pub(crate) use cairn_installation_core::parallel;
pub use cairn_installation_core::performance;

pub(crate) mod platform;
pub mod plugins;
pub mod process;
pub(crate) mod project_archives;
pub mod project_git;
pub mod project_workspaces;
pub mod projects;
pub mod provider;
pub mod reads;
pub mod recovery;
pub mod relay;
mod resume_selection;
pub mod rpc;
pub mod rules;

pub(crate) use cairn_installation_core::run_limits;

pub mod run_output;

pub use cairn_installation_core::run_retry;

pub mod run_status;
pub mod runner;
pub mod runs;
pub mod service;
pub mod skills;
pub mod storage;
pub mod store;

pub use cairn_installation_core::supervisor;

pub(crate) mod task_storage;
pub mod timeline;

pub use cairn_installation_core::tls;
pub use cairn_installation_core::toolkit;
pub use cairn_installation_core::validation;

pub mod vault;
pub mod waits;
pub mod worker;

pub mod agents;

#[cfg(test)]
extern crate self as cairn_installation;

#[cfg(test)]
mod test_capture;

#[cfg(test)]
pub(crate) mod test_process;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
pub(crate) mod common;

#[cfg(test)]
#[path = "../tests/fixtures/plugin_grants.rs"]
pub(crate) mod plugin_grant_fixture;

#[cfg(test)]
pub(crate) use common::{
    account_fixture, agent_fixture, attempt_fixture, node_fixture, relay_fixture, run_fixture,
};
