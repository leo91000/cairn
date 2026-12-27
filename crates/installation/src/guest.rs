//! Paths that an execution sees. Linux mounts them at the same place in every run.
//! macOS has no mount namespaces, so its launcher passes each run's real paths.
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) const TOOLS: &str = "CAIRN_GUEST_TOOLS";
pub(crate) const ENVIRONMENT: &str = "CAIRN_GUEST_ENVIRONMENT";
pub(crate) const POOL: &str = "CAIRN_GUEST_POOL";
pub(crate) const PLAN: &str = "CAIRN_GUEST_PLAN";
pub(crate) const INBOX: &str = "CAIRN_GUEST_INBOX";

const HOME: &str = "/home/node";
pub(crate) const CHAT: &str = "/run/cairn-chat";

fn path(variable: &str, mounted: &str) -> PathBuf {
    if cfg!(target_os = "macos")
        && let Some(path) = std::env::var_os(variable).filter(|path| !path.is_empty())
    {
        return path.into();
    }
    mounted.into()
}

/// Lets a helper with a cleared environment find the same paths.
pub(crate) fn inherited() -> impl Iterator<Item = (&'static str, std::ffi::OsString)> {
    [TOOLS, ENVIRONMENT, POOL, PLAN, INBOX]
        .into_iter()
        .filter(|_| cfg!(target_os = "macos"))
        .filter_map(|name| std::env::var_os(name).map(|value| (name, value)))
}

pub fn home() -> PathBuf {
    path("HOME", HOME)
}

pub(crate) fn tools() -> PathBuf {
    path(TOOLS, "/opt/cairn-native-tools")
}

/// The private directory with the control socket and the startup gate.
pub fn environment() -> PathBuf {
    path(ENVIRONMENT, "/run/cairn-environment")
}

pub(crate) fn pool() -> PathBuf {
    path(POOL, "/run/cairn-pool-capacity")
}

pub fn plan() -> PathBuf {
    path(PLAN, "/run/cairn-plan.json")
}

/// The manager writes plans with the mounted paths. Replace them where nothing is
/// mounted, except in what the user wrote.
pub fn localize(plan: &mut Value) {
    if cfg!(target_os = "macos") {
        rewrite(plan, &home(), &path(INBOX, CHAT));
    }
}

/// Chat fields with the user's own words.
const USER_TEXT: [&str; 2] = ["prompt", "text"];

fn rewrite(value: &mut Value, home: &Path, inbox: &Path) {
    match value {
        Value::String(text) => {
            for (mounted, real) in [(HOME, home), (CHAT, inbox)] {
                if text.contains(mounted) {
                    *text = replace(text, mounted, &real.to_string_lossy());
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                rewrite(value, home, inbox);
            }
        }
        Value::Object(values) => {
            for (key, value) in values {
                if !(value.is_string() && USER_TEXT.contains(&key.as_str())) {
                    rewrite(value, home, inbox);
                }
            }
        }
        _ => {}
    }
}

/// Replaces whole path prefixes only: `/home/nodejs` is another directory.
fn replace(text: &str, mounted: &str, real: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(mounted) {
        let (before, found) = rest.split_at(start);
        let after = &found[mounted.len()..];
        let whole = after
            .chars()
            .next()
            .is_none_or(|next| !next.is_alphanumeric() && next != '-' && next != '_');
        result += before;
        result += if whole { real } else { mounted };
        rest = after;
    }
    result + rest
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plan_paths_become_real_ones_without_touching_user_text() {
        let mut plan = json!({
            "chat": {
                "prompt": "Why does /home/node exist?",
                "instructions": "Read /home/node/.agents/skills/0/SKILL.md, not /home/nodejs.",
                "images": ["/run/cairn-chat/turn/image.png"],
                "execution": { "text": "Open /run/cairn-chat/a" },
            },
            "args": ["--home", "/home/node"],
        });
        rewrite(
            &mut plan,
            Path::new("/data/runs/one/home"),
            Path::new("/var/cairn/inbox"),
        );

        assert_eq!(
            plan,
            json!({
                "chat": {
                    "prompt": "Why does /home/node exist?",
                    "instructions":
                        "Read /data/runs/one/home/.agents/skills/0/SKILL.md, not /home/nodejs.",
                    "images": ["/var/cairn/inbox/turn/image.png"],
                    "execution": { "text": "Open /run/cairn-chat/a" },
                },
                "args": ["--home", "/data/runs/one/home"],
            })
        );
    }
}
