//! Maps the Linux paths of an execution plan to this computer.
//!
//! A manager writes plans for its own Linux paths and expects a private mount
//! namespace. Windows has neither, so every path in a plan is rewritten before a
//! workload reads it, and paths that a workload reports are mapped back.
use crate::{
    error::{Error, Result},
    microvm::plan::{CHAT_INBOX, ENTRYPOINT, HOME},
    validation::text,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

const TEMPORARY: &str = "/tmp";

/// The directories of one attempt on this computer.
pub(super) struct Locations {
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub output: PathBuf,
    pub temporary: PathBuf,
    pub inbox: PathBuf,
    /// The Cairn binary that plans name for hooks and MCP commands.
    pub executable: PathBuf,
}

#[derive(Clone)]
pub(super) struct Paths {
    /// Guest and host spellings, the most specific guest path first.
    rules: Vec<(String, String)>,
}

impl Paths {
    pub fn new(plan: &Value, at: &Locations) -> Result<Self> {
        let run = text(plan, "runId");
        crate::validation::uuid(run)?;
        let project_root = text(plan, "projectRoot");
        let data = text(plan, "guestDataRoot");
        if !project_root.starts_with('/') || !data.starts_with('/') {
            return Err(Error::bad("Invalid native project root."));
        }
        let output = format!("{}/runs/{run}/output", data.trim_end_matches('/'));
        let mut rules = vec![
            (project_root.to_owned(), spelled(&at.workspace)),
            (output, spelled(&at.output)),
            (HOME.to_owned(), spelled(&at.home)),
            (CHAT_INBOX.to_owned(), spelled(&at.inbox)),
            (ENTRYPOINT.to_owned(), spelled(&at.executable)),
            (TEMPORARY.to_owned(), spelled(&at.temporary)),
        ];
        rules.sort_by_key(|(guest, _)| std::cmp::Reverse(guest.len()));
        Ok(Self { rules })
    }

    /// Rewrites every string of a plan, including the instructions that name
    /// the workspace, the skills and the attachments.
    pub fn rewrite(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.text(text),
            Value::Array(values) => values.iter_mut().for_each(|value| self.rewrite(value)),
            Value::Object(values) => values.values_mut().for_each(|value| self.rewrite(value)),
            _ => {}
        }
    }

    pub fn text(&self, input: &str) -> String {
        let path = !input.contains(char::is_whitespace);
        let mut output = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(at) = rest.find('/') {
            let (before, candidate) = rest.split_at(at);
            output.push_str(before);
            let separated = output.chars().next_back().is_none_or(|c| !joins(c));
            let rule = self.rules.iter().find(|(guest, _)| {
                separated
                    && candidate
                        .strip_prefix(guest.as_str())
                        .is_some_and(|after| after.chars().next().is_none_or(|c| !continues(c)))
                    // Prose can mean the temporary directory of another computer.
                    && (guest != TEMPORARY || (path && output.is_empty()))
            });
            if let Some((guest, host)) = rule {
                output.push_str(host);
                rest = &candidate[guest.len()..];
            } else {
                output.push('/');
                rest = &candidate[1..];
            }
        }
        output.push_str(rest);
        output
    }

    /// The file that a workload or the manager names, and the directory that
    /// must contain it. The home holds credentials and is never exported.
    pub fn exported(&self, path: &str, at: &Locations) -> Result<(PathBuf, PathBuf)> {
        let source = PathBuf::from(self.text(path));
        let plain = source.components().all(|part| {
            !matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        });
        [&at.workspace, &at.output, &at.temporary]
            .into_iter()
            .find(|root| plain && source.starts_with(root))
            .map(|root| (source.clone(), root.clone()))
            .ok_or_else(|| {
                Error::forbidden(
                    "Native artifacts must be in this conversation's workspace, output directory or /tmp.",
                )
            })
    }
}

/// Forward slashes work in every Windows tool, in Git Bash and inside JSON.
pub(super) fn spelled(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    text.strip_prefix("//?/")
        .map_or_else(|| text.clone(), str::to_owned)
}

/// A slash after one of these continues another path or address.
fn joins(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '~' | '\\' | '}')
}

/// One of these after a guest path belongs to a longer name.
fn continues(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RUN: &str = "6a1c1b1e-6a67-4a94-8d24-0d1d1f6f3c11";

    fn locations() -> Locations {
        let at = |name: &str| {
            let separator = std::path::MAIN_SEPARATOR;
            PathBuf::from(format!("D:{separator}cairn{separator}{name}"))
        };
        Locations {
            home: at("home"),
            workspace: at("workspaces"),
            output: at("output"),
            temporary: at("tmp"),
            inbox: at("inbox"),
            executable: at("cairn.exe"),
        }
    }

    fn paths() -> Paths {
        let plan = json!({
            "runId": RUN,
            "guestDataRoot": "/data",
            "projectRoot": format!("/data/runs/{RUN}/workspace"),
        });
        Paths::new(&plan, &locations()).unwrap()
    }

    #[test]
    fn plan_paths_are_rewritten_at_component_boundaries() {
        let paths = paths();
        let root = format!("/data/runs/{RUN}/workspace");
        assert_eq!(paths.text(&root), "D:/cairn/workspaces");
        assert_eq!(
            paths.text(&format!("{root}/a/b")),
            "D:/cairn/workspaces/a/b"
        );
        assert_eq!(
            paths.text(&format!("{root}-old/a")),
            format!("{root}-old/a")
        );
        assert_eq!(
            paths.text("Read /home/node/.agents/skills/0/SKILL.md, then /run/cairn-chat/a.png."),
            "Read D:/cairn/home/.agents/skills/0/SKILL.md, then D:/cairn/inbox/a.png."
        );
        assert_eq!(paths.text("/bin:/home/node/bin"), "/bin:D:/cairn/home/bin");
    }

    #[test]
    fn unrelated_text_is_preserved() {
        let paths = paths();
        for text in [
            "https://example.com/home/node/guide",
            "./tmp/file",
            "/home/nodejs",
            "The server keeps it in /tmp/report.txt",
            "a // b / c",
            "",
        ] {
            assert_eq!(paths.text(text), text);
        }
        assert_eq!(paths.text("/tmp/report.txt"), "D:/cairn/tmp/report.txt");
    }

    #[test]
    fn nested_plan_values_are_rewritten() {
        let mut plan = json!({ "chat": { "roots": ["/home/node/x", 3, null] } });
        paths().rewrite(&mut plan);
        assert_eq!(plan["chat"]["roots"], json!(["D:/cairn/home/x", 3, null]));
    }

    #[test]
    fn exports_accept_both_spellings_and_never_the_home() {
        let (paths, at) = (paths(), locations());
        let native = at.temporary.join("a.txt");
        for path in ["/tmp/a.txt", "D:/cairn/tmp/a.txt", native.to_str().unwrap()] {
            assert_eq!(paths.exported(path, &at).unwrap().1, at.temporary);
        }
        for path in [
            "/home/node/.codex/auth.json",
            "D:\\cairn\\home\\x",
            "D:/cairn/tmp/../home/x",
            "C:\\Windows\\win.ini",
            "tmp/a.txt",
        ] {
            assert!(paths.exported(path, &at).is_err(), "{path}");
        }
    }
}
