//! Translate the scheduler's persisted capacity reasons once, for all conversation clients.
//! Older queued executions have only the human-readable reason.
use super::schedule::CAPACITY_WAIT_REASON;
use crate::nodes::{
    disk_capacity,
    placement::{CAPACITY_DETAILS, NO_CAPACITY},
};
use cairn_contracts::DiskWait;

const FRESH_SAMPLE: &str = " is awaiting a fresh capacity measurement after refusing preparation";

pub(crate) fn disk_wait(reason: &str) -> Option<DiskWait> {
    disk_wait_for(reason, None)
}

/// Recovery and ordinary scheduling must agree on when a measurement
/// supersedes the last shortage for this node.
pub(super) fn capacity_reason(previous: Option<&str>, detail: &str) -> String {
    let reason = format!("{CAPACITY_WAIT_REASON} {detail}");
    // A native slot or workspace refusal also requires a fresh sample.
    // Keep that controller's original reason until it reports again.
    if let Some(previous) = previous
        && previous.starts_with(CAPACITY_WAIT_REASON)
        && let Some((_, selected)) = previous.split_once(" Selected node: ")
        && let Some(name) = selected.strip_suffix('.')
        && let Some(nodes) = detail
            .strip_prefix(NO_CAPACITY)
            .and_then(|s| s.strip_prefix(CAPACITY_DETAILS))
        && candidates(nodes).any(|node| node.strip_suffix(FRESH_SAMPLE) == Some(name))
        && disk_wait(&reason).is_none()
    {
        return previous.to_owned();
    }

    let Some(previous) = previous else {
        return reason;
    };
    let Some(last) = disk_wait(previous) else {
        return reason;
    };

    // The inventory is ordered by heartbeat. Keep the displayed measurement
    // first while the same node is still eligible, using the new figures.
    // This only orders the explanation, never the placement candidates.
    if let Some(name) = last.node_name.as_deref()
        && let Some(nodes) = detail
            .strip_prefix(NO_CAPACITY)
            .and_then(|s| s.strip_prefix(CAPACITY_DETAILS))
    {
        let mut reports: Vec<_> = candidates(nodes).collect();
        if let Some(index) = reports.iter().position(|report| {
            report
                .strip_prefix(name)
                .and_then(|suffix| suffix.strip_prefix(" needs "))
                .and_then(shortfall_gb)
                .is_some()
        }) {
            if index == 0 {
                return reason;
            }
            reports[..=index].rotate_right(1);
            return format!(
                "{CAPACITY_WAIT_REASON} {NO_CAPACITY}{CAPACITY_DETAILS}\n{}. The existing environment is preserved.",
                reports.join(";\n")
            );
        }
    }

    if let Some(next) = disk_wait_for(&reason, last.node_name.as_deref())
        && next.checking
        && (next.node_name.is_none() || next.node_name == last.node_name)
    {
        return previous.to_owned();
    }

    reason
}

fn candidates(nodes: &str) -> impl Iterator<Item = &str> {
    // Older messages separated candidates with a space after the semicolon.
    let separator = if nodes.starts_with('\n') { ";\n" } else { "; " };
    nodes
        .strip_suffix(". The existing environment is preserved.")
        .unwrap_or(nodes)
        .trim_start()
        .split(separator)
}

fn disk_wait_for(reason: &str, preferred: Option<&str>) -> Option<DiskWait> {
    let detail = reason
        .strip_prefix(CAPACITY_WAIT_REASON)?
        .trim_start()
        .strip_prefix(NO_CAPACITY)?;
    let mut wait = DiskWait {
        checking: true,
        node_name: None,
        shortfall_gb: None,
    };
    if let Some(nodes) = detail.strip_prefix(CAPACITY_DETAILS) {
        let mut checking = None;
        for node in candidates(nodes) {
            if let Some((name, deficit)) = node.rsplit_once(" needs ")
                && let Some(shortfall) = shortfall_gb(deficit)
            {
                wait.node_name = Some(name.to_owned());
                wait.shortfall_gb = Some(shortfall);
                wait.checking = false;
                return Some(wait);
            }
            if let Some((name, _)) = node
                .rsplit_once(" is measuring disk ")
                .or_else(|| node.rsplit_once(" could not measure disk preparation"))
                .or_else(|| node.rsplit_once(" is measuring its staging reserve"))
                .or_else(|| {
                    node.rsplit_once(FRESH_SAMPLE)
                        .filter(|(name, _)| Some(*name) == preferred)
                })
                .or_else(|| {
                    node.rsplit_once(
                        " reports disk pressure and is updating its capacity measurement",
                    )
                })
                .or_else(|| node.rsplit_once(" is retiring the previous disk in the background"))
                .or_else(|| node.rsplit_once(" is retiring a disk in the background"))
            {
                // Keep looking for a measured deficit, even if the preferred
                // node is still measuring.
                if checking.is_none() || preferred == Some(name) {
                    checking = Some(name.to_owned());
                }
            }
        }
        wait.node_name = Some(checking?);
    } else if let Some(activity) = detail.strip_prefix(" can take this work while ") {
        let (name, _) = activity.rsplit_once(" measures disk space in inactive environments.")
            .or_else(|| activity.rsplit_once(" awaits confirmation of background disk retirement or a fresh capacity report."))?;
        wait.node_name = Some(name.to_owned());
    } else if detail.contains(disk_capacity::NATIVE_PREPARATION_HEADROOM)
        || detail.contains(disk_capacity::NATIVE_PREPARATION_SHARED_BUDGET)
        || detail.contains(disk_capacity::NATIVE_DISK_RETIRING_MESSAGE)
        || detail.starts_with(" can stage this native workspace yet.")
    {
        wait.checking = detail.contains(disk_capacity::NATIVE_DISK_RETIRING_MESSAGE)
            || detail.starts_with(" can stage this native workspace yet.");
        wait.shortfall_gb = detail
            .split_once(" GB more disk space")
            .and_then(|(prefix, _)| prefix.split_whitespace().next_back())
            .map(str::to_owned);
        wait.node_name = detail
            .rsplit_once(" Selected node: ")
            .and_then(|(_, name)| name.strip_suffix('.'))
            .map(str::to_owned);
    } else if detail != " can take this work before its preparation is measured." {
        return None;
    }
    Some(wait)
}

fn shortfall_gb(deficit: &str) -> Option<String> {
    let (amount, _) = deficit.split_once(" GB more disk space")?;
    amount
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)?;
    Some(amount.to_owned())
}
