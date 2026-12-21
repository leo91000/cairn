//! Translate the scheduler's persisted capacity reasons once, for all conversation clients.
//! Older queued executions have only the human-readable reason.
use super::schedule::CAPACITY_WAIT_REASON;
use crate::nodes::{
    disk_capacity,
    placement::{CAPACITY_DETAILS, NO_CAPACITY},
};
use cairn_contracts::DiskWait;

const FRESH_SAMPLE: &str = " is awaiting a fresh capacity measurement after refusing preparation";

/// Recovery and ordinary scheduling must agree on when a measurement
/// supersedes the last shortage for this node.
pub(super) fn capacity_reason(previous: Option<&str>, detail: &str) -> String {
    let reason = format!("{CAPACITY_WAIT_REASON} {detail}");
    let Some(previous) = previous.filter(|s| s.starts_with(CAPACITY_WAIT_REASON)) else {
        return reason;
    };

    let last = disk_wait(previous);
    let Some(nodes) = detail
        .strip_prefix(NO_CAPACITY)
        .and_then(|s| s.strip_prefix(CAPACITY_DETAILS))
    else {
        // A controller may describe a single node without a placement list.
        let Some(next) = disk_wait(&reason).filter(|wait| wait.checking) else {
            return reason;
        };
        let name = next
            .node_name
            .as_deref()
            .or_else(|| last.as_ref()?.node_name.as_deref());
        if let Some(name) = name
            && let Some(measured) = measurements(previous, last.as_ref()).get(name)
        {
            return placement_reason(&[measured]);
        }
        return reason;
    };

    // Inventory order changes with heartbeats. Keep the displayed candidate
    // first while it is still eligible. Only carry a figure over a check for
    // that same candidate, never over a different refusal or a removed node.
    let mut retained = measurements(previous, last.as_ref());
    let displayed = last.as_ref().and_then(|wait| wait.node_name.as_deref());
    let selected = previous
        .split_once(" Selected node: ")
        .and_then(|(_, s)| s.strip_suffix('.'));
    if let Some(name) = displayed
        && selected.is_none()
    {
        retained
            .entry(name.to_owned())
            .or_insert_with(|| format!("{name} is measuring disk capacity"));
    }
    let mut reports = Vec::new();
    let mut first = None;
    for report in candidates(nodes) {
        let fresh = report.strip_suffix(FRESH_SAMPLE);
        let checking = checking_node(report).or(fresh);
        let node = measured_node(report).or(checking);
        if node.is_some() && node == displayed {
            first = Some(reports.len());
        }

        let report = if let Some(saved) = checking.and_then(|name| retained.get(name)) {
            saved.as_str()
        } else if fresh.is_some() && fresh == selected && disk_wait(&reason).is_none() {
            // A slot or workspace refusal also waits for a new sample.
            return previous.to_owned();
        } else {
            report
        };
        reports.push(report);
    }

    if let Some(index) = first {
        reports[..=index].rotate_right(1);
    }
    placement_reason(&reports)
}

fn placement_reason(reports: &[&str]) -> String {
    format!(
        "{CAPACITY_WAIT_REASON} {NO_CAPACITY}{CAPACITY_DETAILS}\n{}. The existing environment is preserved.",
        reports.join(";\n")
    )
}

fn measurements(
    previous: &str,
    last: Option<&DiskWait>,
) -> std::collections::HashMap<String, String> {
    let mut measured = std::collections::HashMap::new();
    if let Some(nodes) = previous
        .strip_prefix(CAPACITY_WAIT_REASON)
        .and_then(|s| s.trim_start().strip_prefix(NO_CAPACITY))
        .and_then(|s| s.strip_prefix(CAPACITY_DETAILS))
    {
        for report in candidates(nodes) {
            if let Some(name) = measured_node(report) {
                measured.insert(name.to_owned(), report.to_owned());
            }
        }
    } else if let Some(wait) = last
        && let (Some(name), Some(gb)) = (&wait.node_name, &wait.shortfall_gb)
    {
        measured.insert(
            name.clone(),
            format!("{name} needs {gb} GB more disk space (last measurement)"),
        );
    }
    measured
}

fn measured_node(report: &str) -> Option<&str> {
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
            if let Some((name, deficit)) = node.rsplit_once(" needs ")
                && let Some(shortfall) = shortfall_gb(deficit)
            {
                wait.node_name = Some(name.to_owned());
                wait.shortfall_gb = Some(shortfall);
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
