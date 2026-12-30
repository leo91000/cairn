//! Deterministic walkthrough of the selected patch. No prompt, provider call,
//! repository command or shared cache is involved.
use super::*;

fn priority(file: &ReviewFile) -> u8 {
    if file.kind == "conflict" || file.kind == "deleted" {
        0
    } else if file.binary || file.truncated {
        1
    } else if file.path.contains("test") || file.path.contains("spec") {
        4
    } else if file.path.ends_with(".sql") || file.path.contains("migration") {
        2
    } else {
        3
    }
}

impl Selection {
    pub(super) fn guide(&self, db: &Db<'_>, chat: &str, account: Option<&str>) -> Result<Value> {
        self.require_current()?;
        let mut files = self.files(db, chat, account)?;
        files.sort_by_key(|file| {
            (
                file.read,
                priority(file),
                std::cmp::Reverse(u64::from(file.added) + u64::from(file.removed)),
            )
        });
        let mut steps = vec![format!(
            "Local checklist for {} files at {}. Unread files come first.",
            files.len(),
            self.revision.head.as_deref().unwrap_or_default()
        )];
        steps.extend(self.revision.warnings.iter().cloned());
        for (index, file) in files.iter().enumerate() {
            let lines = self.lines(db, &file.path)?;
            let additions = || lines.iter().filter(|line| line.old_line.is_none());
            let hazard = additions().find(|line| {
                [
                    "unwrap(", "expect(", "panic!", "throw ", "catch ", "unsafe ", "DELETE ",
                    "DROP ",
                ]
                .iter()
                .any(|token| line.text.contains(token))
            });
            let anchor = hazard.or_else(|| additions().next());
            let focus = match file.kind.as_str() {
                "conflict" => "Verify both sides of the conflict and check for leftover markers.",
                "deleted" => "Check remaining callers and references to this removed file.",
                "renamed" => "Verify imports and case-sensitive references to the old path.",
                _ if file.binary => "Inspect the binary locally and validate its format and size.",
                _ if file.truncated => {
                    "Read the complete patch locally before marking this file reviewed."
                }
                _ if priority(file) == 2 => {
                    "Check existing data, transaction boundaries and upgrade order."
                }
                _ if priority(file) == 4 => {
                    "Match these assertions to changed behavior and failure paths."
                }
                _ if hazard.is_some() => {
                    "Check failure handling and the state left behind after an error."
                }
                _ if file.removed > file.added => {
                    "Identify which previous behavior is lost and check its callers."
                }
                _ => "Trace the changed input through its callers and check boundary cases.",
            };
            let location = anchor
                .and_then(|l| l.new_line)
                .map(|n| format!(":{n}"))
                .unwrap_or_default();
            steps.push(format!(
                "{}. {}{} (+{} −{})  {}",
                index + 1,
                file.path,
                location,
                file.added,
                file.removed,
                focus
            ));
        }
        if !files.is_empty() && !files.iter().any(|f| priority(f) == 4) {
            steps.push(
                "No test path identified in this comparison. Check existing regression coverage."
                    .into(),
            );
        }
        Ok(json!({ "guide": steps.join("\n\n"), "revision": self.revision }))
    }
}
