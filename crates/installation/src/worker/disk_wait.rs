//! Translate the scheduler's persisted capacity reasons once, for all conversation clients.
//! Older queued executions have only the human-readable reason.
use super::schedule::CAPACITY_WAIT_REASON;
use crate::nodes::{
    disk_capacity,
    placement::{CAPACITY_DETAILS, NO_CAPACITY},
};
use cairn_contracts::DiskWait;

const UNKNOWN_DEFICIT: &str = " needs more disk space";
const FRESH_SAMPLE: &str = " is awaiting a fresh capacity measurement after refusing preparation";

/// IDs travel with the corresponding entries in the persisted reason. They
/// stay inside the installation. Legacy rows have only their display names.
pub(super) fn capacity_update(
    previous: Option<&str>,
    old_nodes: &[String],
    detail: &str,
    mut ids: Vec<String>,
) -> (String, Vec<String>) {
    let reason = format!("{CAPACITY_WAIT_REASON} {detail}");
    let Some(previous) = previous.filter(|s| s.starts_with(CAPACITY_WAIT_REASON)) else {
        return (reason, ids);
    };
    let last = disk_wait(previous);
    let selected = previous
        .split_once(" Selected node: ")
        .and_then(|(_, s)| s.strip_suffix('.'));
    let mut measured = std::collections::HashMap::new();
    let mut displayed = None;
    let by_id = !old_nodes.is_empty() && !ids.is_empty();
    let key = |nodes: &[String], index: usize, name: &str| {
        if by_id {
            nodes.get(index).cloned().unwrap_or_default()
        } else {
            name.to_owned()
        }
    };
    if let Some(nodes) = previous
        .strip_prefix(CAPACITY_WAIT_REASON)
        .and_then(|s| s.trim_start().strip_prefix(NO_CAPACITY))
        .and_then(|s| s.strip_prefix(CAPACITY_DETAILS))
    {
        for (index, report) in candidates(nodes).enumerate() {
            if let Some(name) = measured_node(report) {
                let identity = key(old_nodes, index, name);
                if measured.is_empty() {
                    displayed = Some(identity.clone());
                }
                measured.insert(identity, report[name.len()..].to_owned());
            } else if let Some(name) = checking_node(report) {
                displayed.get_or_insert_with(|| key(old_nodes, index, name));
            }
        }
    } else if let Some(wait) = &last
        && let Some(name) = &wait.node_name
    {
        let identity = key(old_nodes, 0, name);
        displayed = Some(identity.clone());
        if !wait.checking {
            let suffix = wait.shortfall_gb.as_ref().map_or_else(
                || UNKNOWN_DEFICIT.to_owned(),
                |gb| format!(" needs {gb} GB more disk space (last measurement)"),
            );
            measured.insert(identity, suffix);
        }
    }

    let Some(nodes) = detail
        .strip_prefix(NO_CAPACITY)
        .and_then(|s| s.strip_prefix(CAPACITY_DETAILS))
    else {
        // An older controller can confirm the shortage without quantifying
        // it. Keep the last measurement until a new number supersedes it.
        if let Some(next) = disk_wait(&reason).filter(|wait| wait.shortfall_gb.is_none()) {
            if next.node_name.is_none() && ids.is_empty() && last.is_some() {
                return (previous.to_owned(), old_nodes.to_vec());
            }
            if let Some(name) = next.node_name.as_deref()
                && let Some(suffix) = measured.get(&key(&ids, 0, name))
            {
                return (placement_reason(&[format!("{name}{suffix}")]), ids);
            }
        }
        return (reason, ids);
    };

    // Inventory order changes with heartbeats. Refresh all current reports,
    // keeping the displayed candidate first while it is still eligible.
    let mut reports = Vec::new();
    let mut first = None;
    for (index, report) in candidates(nodes).enumerate() {
        let fresh = report.strip_suffix(FRESH_SAMPLE);
        let checking = checking_node(report).or(fresh);
        let Some(name) = measured_node(report).or(checking) else {
            reports.push(report.to_owned());
            continue;
        };
        let identity = key(&ids, index, name);
        if Some(&identity) == displayed.as_ref() {
            first = Some(index);
        }
        if checking.is_some()
            && let Some(suffix) = measured.get(&identity)
        {
            reports.push(format!("{name}{suffix}"));
        } else if fresh.is_some() && Some(&identity) == displayed.as_ref() && last.is_some() {
            reports.push(format!("{name} is measuring disk capacity"));
        } else if fresh.is_some()
            && last.is_none()
            && let Some(selected) = selected
            && identity == key(old_nodes, 0, selected)
            && disk_wait(&reason).is_none()
        {
            // Occupied slots and busy workspaces also require a fresh sample.
            let (cause, _) = previous.split_once(" Selected node: ").unwrap();
            return (
                format!("{cause} Selected node: {name}."),
                ids.get(index).cloned().into_iter().collect(),
            );
        } else {
            reports.push(report.to_owned());
        }
    }

    if let Some(index) = first {
        reports[..=index].rotate_right(1);
        if ids.len() == reports.len() {
            ids[..=index].rotate_right(1);
        }
    }
    (placement_reason(&reports), ids)
}

#[cfg(test)]
pub(super) fn capacity_reason(previous: Option<&str>, detail: &str) -> String {
    capacity_update(previous, &[], detail, Vec::new()).0
}

fn placement_reason(reports: &[String]) -> String {
    format!(
        "{CAPACITY_WAIT_REASON} {NO_CAPACITY}{CAPACITY_DETAILS}\n{}. The existing environment is preserved.",
        reports.join(";\n")
    )
}

fn measured_node(report: &str) -> Option<&str> {
    if let Some(name) = report.strip_suffix(UNKNOWN_DEFICIT) {
        return Some(name);
    }
    let (name, deficit) = report.rsplit_once(" needs ")?;
    shortfall_gb(deficit)?;
    Some(name)
}

fn checking_node(report: &str) -> Option<&str> {
    let node = report
        .rsplit_once(" (")
        .filter(|(_, suffix)| suffix.ends_with(')'))
        .map_or(report, |(node, _)| node);
    [
        " is measuring disk capacity",
        " is measuring disk preparation",
        " could not measure disk preparation",
        " is measuring its staging reserve",
        " reports disk pressure and is updating its capacity measurement",
        " is retiring the previous disk in the background",
        " is retiring a disk in the background",
    ]
    .iter()
    .find_map(|suffix| node.strip_suffix(suffix))
}

fn candidates(nodes: &str) -> impl Iterator<Item = &str> {
    // Older messages separated candidates with a space after the semicolon.
    let separator = if nodes.starts_with('\n') { ";\n" } else { "; " };
    nodes
        .rsplit_once(". The existing environment is preserved.")
        .map_or(nodes, |(list, _)| list)
        .trim_start()
        .split(separator)
}

/// A fresh report can advance a shortage or a pending disk check.
/// Slot and workspace waits keep their original delay.
pub(super) fn disk_candidates(reason: &str, ids: Vec<String>) -> Vec<String> {
    let Some(nodes) = reason
        .strip_prefix(CAPACITY_WAIT_REASON)
        .and_then(|s| s.trim_start().strip_prefix(NO_CAPACITY))
        .and_then(|s| s.strip_prefix(CAPACITY_DETAILS))
    else {
        return ids;
    };
    ids.into_iter()
        .zip(candidates(nodes))
        .filter_map(|(id, report)| {
            measured_node(report)
                .or_else(|| checking_node(report))
                .map(|_| id)
        })
        .collect()
}

pub(super) fn pending_admission(state: &cairn_contracts::ExecutionState) -> bool {
    state.status == crate::run_status::RunStatus::Running
        && state.cancel_requested_at.is_none()
        && state.account_required.is_none()
        && state
            .account_wait_reason
            .as_deref()
            .and_then(disk_wait)
            .is_some()
}

pub(crate) fn disk_wait(reason: &str) -> Option<DiskWait> {
    disk_wait_detail(reason.strip_prefix(CAPACITY_WAIT_REASON)?.trim_start())
}

pub(crate) fn disk_wait_detail(detail: &str) -> Option<DiskWait> {
    let detail = detail.strip_prefix(NO_CAPACITY)?;
    let mut wait = DiskWait {
        checking: true,
        node_name: None,
        shortfall_gb: None,
    };
    if let Some(nodes) = detail.strip_prefix(CAPACITY_DETAILS) {
        let mut checking = None;
        for node in candidates(nodes) {
            if let Some(name) = measured_node(node) {
                wait.node_name = Some(name.to_owned());
                wait.shortfall_gb = node[name.len()..]
                    .strip_prefix(" needs ")
                    .and_then(shortfall_gb);
                wait.checking = false;
                return Some(wait);
            }
            if checking.is_none() {
                checking = checking_node(node).map(str::to_owned);
            }
        }
        wait.node_name = Some(checking?);
    } else if let Some(activity) = detail.strip_prefix(" can take this work while ") {
        let (name, _) = activity.rsplit_once(" measures disk space in inactive environments.")
            .or_else(|| activity.rsplit_once(" awaits confirmation of background disk retirement or a fresh capacity report."))?;
        wait.node_name = Some(name.to_owned());
    } else {
        let (cause, selected) = detail
            .split_once(" Selected node: ")
            .map_or((detail, None), |(cause, name)| {
                (cause, name.strip_suffix('.'))
            });
        wait.node_name = selected.map(str::to_owned);
        if cause.starts_with(crate::runner::VM_DISK_SHORTAGE)
            || cause.contains(disk_capacity::NATIVE_PREPARATION_HEADROOM)
            || cause.contains(disk_capacity::NATIVE_PREPARATION_SHARED_BUDGET)
        {
            wait.checking = false;
            wait.shortfall_gb = cause
                .split_once(" GB more disk space")
                .and_then(|(prefix, _)| prefix.split_whitespace().next_back())
                .map(str::to_owned);
        } else if !cause.contains(disk_capacity::NATIVE_DISK_RETIRING_MESSAGE)
            && !cause.starts_with(" can stage this native workspace yet.")
            && cause != " can take this work before its preparation is measured."
        {
            return None;
        }
    }
    Some(wait)
}

fn shortfall_gb(deficit: &str) -> Option<String> {
    let (amount, reason) = deficit.split_once(" GB more disk space (")?;
    let reason = reason.strip_suffix(')')?;
    if reason.is_empty() || reason.contains(['(', ')']) {
        return None;
    }
    amount
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)?;
    Some(amount.to_owned())
}
