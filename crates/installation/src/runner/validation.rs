//! What a controller accepts in an execution plan.
use crate::{
    config::now,
    error::{Error, Result},
    microvm::plan::{CHAT_INBOX, HOME, MAX_ENVIRONMENT_MS, Plan},
    validation::uuid,
};
use serde_json::Value;
use std::path::Path;

pub(crate) fn normalized(path: &Path) -> bool {
    let plain = path.components().all(|part| {
        !matches!(
            part,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    });
    // The manager's Linux paths have no drive on a Windows node.
    path.has_root() && plain && !path.to_string_lossy().contains("//")
}

/// `null` means unlimited; otherwise a deadline in the next 13 hours.
fn valid_expiry(expires: Option<&Value>) -> bool {
    match expires {
        Some(Value::Null) => true,
        Some(value) => value
            .as_i64()
            .is_some_and(|n| n > now() && n <= now() + MAX_ENVIRONMENT_MS),
        None => false,
    }
}

fn import_allowed(source: &Path, target: &Path, run_root: &Path) -> bool {
    let target_allowed = target.starts_with(run_root)
        || target == Path::new(HOME)
        || target == Path::new(CHAT_INBOX);
    normalized(source) && source.starts_with(run_root) && normalized(target) && target_allowed
}

pub(crate) fn validate(plan: &Plan, id: &str, data: &Path) -> Result<()> {
    uuid(plan.run_id())?;
    if plan.id() != id || !valid_expiry(plan.expires()) {
        return Err(Error::bad("Invalid or expired execution plan."));
    }
    let run_root = data.join("runs").join(plan.run_id());
    if !plan.has_imports() {
        return Err(Error::bad("Missing execution imports."));
    }
    for import in plan.imports() {
        if !import_allowed(import.source, Path::new(import.target), &run_root) {
            return Err(Error::bad(
                "Execution import is outside its private workspace.",
            ));
        }
    }
    if !plan.cwd().starts_with(&run_root) {
        return Err(Error::bad("Invalid guest workspace."));
    }
    if let Some(output) = plan.chat_output()
        && Path::new(output) != run_root.join("output/result.md")
    {
        return Err(Error::bad("Invalid result destination."));
    }
    Ok(())
}
