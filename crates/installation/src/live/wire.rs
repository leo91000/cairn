//! What conversation readers receive of tool activity. A call arrives as a short
//! summary; its output, diffs and arguments stay in the stored event and are read
//! when the reader opens it. A subagent's steps stay out of its parent's history,
//! except the latest one, and a finished run of calls arrives folded.
use crate::store::Event;
use cairn_contracts::EventKind;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// Synthetic event standing for a folded run of finished calls.
pub(crate) const FOLDED: &str = "activity.folded";
/// A shorter run of finished calls stays unfolded.
const FOLD_MIN: usize = 3;
const PREVIEW_CHARS: usize = 280;
const REPORT_CHARS: usize = 320;
const TAIL_CHARS: usize = 200;
const COMMAND_CHARS: usize = 1000;
const ERROR_CHARS: usize = 500;
/// Fields of other item types are shortened past these sizes.
const FIELD_CHARS: usize = 1000;
const FIELD_BYTES: usize = 2000;

/// Calls folded and replaced by later snapshots of themselves. Subagents, plans and
/// proposals keep every snapshot: readers merge their successive fields.
const CALLS: [&str; 6] = [
    "command_execution",
    "file_change",
    "mcp_tool_call",
    "web_search",
    "reasoning",
    "collab_tool_call",
];

fn item_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::ItemStarted | EventKind::ItemUpdated | EventKind::ItemCompleted
    )
}

/// What a reader shows whole: replies, the agent's plan and proposals, compactions, and
/// a subagent's latest message, which may be all it reported.
fn summarized(item_type: &str, child: bool) -> bool {
    match item_type {
        "subagent_message" => false,
        "agent_message" | "todo_list" | "context_compaction" => child,
        "proposed_plan" => child,
        _ => true,
    }
}

fn preview(value: &str, chars: usize) -> Option<String> {
    let mut indices = value.char_indices();
    let (end, _) = indices.nth(chars)?;
    Some(format!("{}…", &value[..end]))
}

/// Shortens a string field in place; reports whether it changed.
fn shorten(item: &mut Map<String, Value>, key: &str, chars: usize) -> bool {
    let Some(Value::String(value)) = item.get(key) else {
        return false;
    };
    let Some(short) = preview(value, chars) else {
        return false;
    };
    item.insert(key.to_owned(), Value::String(short));
    true
}

fn present(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    }
}

/// The last line a process wrote, as a running command's live summary.
fn output_tail(output: &str) -> String {
    let line = output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    preview(line, TAIL_CHARS).unwrap_or_else(|| line.to_owned())
}

/// Lines a unified diff adds and removes, without its file headers.
fn diff_counts(diff: &str) -> (usize, usize) {
    static HUNK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^@@ -[0-9]+(?:,([0-9]+))? \+[0-9]+(?:,([0-9]+))? @@").unwrap()
    });
    let (mut added, mut removed) = (0, 0);
    let mut remaining = 0usize;
    for line in diff.lines() {
        if line.starts_with("@@") {
            remaining = HUNK.captures(line).map_or(0, |captures| {
                let count = |index| {
                    captures
                        .get(index)
                        .and_then(|v| v.as_str().parse::<usize>().ok())
                        .unwrap_or(1)
                };
                count(1).saturating_add(count(2))
            });
        } else if line.starts_with(' ') {
            // Context lines count against both sides of the hunk.
            remaining = remaining.saturating_sub(2);
        } else if line.starts_with(['+', '-']) {
            if remaining == 0
                && (line.starts_with("+++ ")
                    || line.starts_with("--- ")
                    || line.starts_with("+++\t")
                    || line.starts_with("---\t"))
            {
                continue;
            }
            remaining = remaining.saturating_sub(1);
            if line.starts_with('+') {
                added += 1;
            } else {
                removed += 1;
            }
        }
    }
    (added, removed)
}

fn summarize_item(item: &mut Map<String, Value>) -> bool {
    let item_type = item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut omitted = false;
    match item_type.as_str() {
        "command_execution" => {
            // Codex can retain the original field alongside the normalized one.
            let original = item.remove("aggregatedOutput");
            omitted |= present(original.as_ref());
            if let Some(output) = item.remove("aggregated_output").or(original) {
                omitted |= present(Some(&output));
                let output = match output {
                    Value::String(text) => text,
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                if !output.is_empty() {
                    item.insert("output_tail".into(), output_tail(&output).into());
                    item.insert("output_bytes".into(), output.len().into());
                }
            }
            omitted |= shorten(item, "command", COMMAND_CHARS);
        }
        "file_change" => {
            if let Some(Value::Array(changes)) = item.get_mut("changes") {
                for change in changes.iter_mut().filter_map(Value::as_object_mut) {
                    for key in ["diff", "patch"] {
                        let Some(value) = change.remove(key) else {
                            continue;
                        };
                        omitted |= present(Some(&value));
                        // The collapsed row still says how much the change adds and removes.
                        if let Value::String(diff) = value {
                            let (added, removed) = diff_counts(&diff);
                            change.insert("added".into(), added.into());
                            change.insert("removed".into(), removed.into());
                        }
                    }
                    // An engine may record other content beside the diff, such as whole files.
                    let large: Vec<String> = change
                        .iter()
                        .filter(|(_, value)| value.to_string().len() > FIELD_BYTES)
                        .map(|(key, _)| key.clone())
                        .collect();
                    for key in large {
                        change.remove(&key);
                        omitted = true;
                    }
                }
            }
        }
        "mcp_tool_call" => {
            if let Some(arguments) = item.remove("arguments") {
                omitted |= present(Some(&arguments));
            }
            if let Some(result) = item.remove("result")
                && present(Some(&result))
            {
                omitted = true;
                if result["isError"] == true {
                    item.insert("result".into(), json!({ "isError": true }));
                }
            }
            match item.get("error") {
                Some(Value::String(_)) => omitted |= shorten(item, "error", ERROR_CHARS),
                Some(error @ (Value::Object(_) | Value::Array(_)))
                    if error.to_string().len() > ERROR_CHARS =>
                {
                    let message = error["message"].as_str().unwrap_or("The tool failed.");
                    let message = preview(message, ERROR_CHARS).unwrap_or_else(|| message.into());
                    item.insert("error".into(), json!({ "message": message }));
                    omitted = true;
                }
                _ => {}
            }
        }
        "reasoning" => omitted |= shorten(item, "text", PREVIEW_CHARS),
        "subagent" => {
            omitted |= shorten(item, "prompt", REPORT_CHARS);
            omitted |= shorten(item, "result", REPORT_CHARS);
        }
        "collab_tool_call" => omitted |= shorten(item, "prompt", REPORT_CHARS),
        "proposed_plan" | "agent_message" => {
            omitted |= shorten(item, "text", REPORT_CHARS);
        }
        _ => {}
    }

    // Any other large field, in a known or unknown item type.
    let keys: Vec<String> = item.keys().cloned().collect();
    for key in keys {
        if matches!(
            key.as_str(),
            "id" | "type" | "parent_id" | "status" | "changes" | "command" | "items"
        ) {
            continue;
        }
        let large = match &item[&key] {
            Value::String(_) => {
                omitted |= item[&key]
                    .as_str()
                    .is_some_and(|value| value.chars().nth(FIELD_CHARS).is_some())
                    && shorten(item, &key, PREVIEW_CHARS);
                false
            }
            value @ (Value::Object(_) | Value::Array(_)) => value.to_string().len() > FIELD_BYTES,
            _ => false,
        };
        if large {
            item.remove(&key);
            omitted = true;
        }
    }
    if omitted {
        item.insert("detail_omitted".into(), true.into());
    }
    omitted
}

fn raw(value: &Value) -> Box<serde_json::value::RawValue> {
    serde_json::value::to_raw_value(value).expect("JSON values serialize")
}

/// Replaces a call's details with its summary. Replies, plans and the run's own
/// events arrive whole; a summary marks `detail_omitted` when it left anything out.
pub(crate) fn summarize(event: &mut Event) {
    if !item_event(&event.kind) {
        return;
    }
    let Some(mut payload) = event
        .payload
        .as_ref()
        .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
    else {
        return;
    };
    let Some(item) = payload.get_mut("item").and_then(Value::as_object_mut) else {
        return;
    };
    let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
    let child = item
        .get("parent_id")
        .and_then(Value::as_str)
        .is_some_and(|parent| !parent.is_empty());
    if !summarized(item_type, child) {
        return;
    }
    let mut omitted = summarize_item(item);
    if let Some(short) = preview(&event.text, PREVIEW_CHARS) {
        event.text = short;
        if !omitted {
            item.insert("detail_omitted".into(), true.into());
            omitted = true;
        }
    }
    if omitted {
        event.payload = Some(raw(&payload));
    }
}

/// The fields of an event's item a page filter decides on.
#[derive(Default)]
struct Item {
    id: String,
    kind: String,
    parent: String,
    status: String,
    failed: bool,
    workspace_tool: bool,
    /// The event of the call's first snapshot in the page.
    first: i64,
    /// The call's first snapshot in the page is its start.
    begins: bool,
}

impl Item {
    fn read(event: &Event) -> Option<Self> {
        if !item_event(&event.kind) {
            return None;
        }
        let payload: Value = serde_json::from_str(event.payload.as_ref()?.get()).ok()?;
        let item = payload.get("item")?;
        let text = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
        let tool = text("tool");
        let workspace_tool = item["server"] == "cairn_workspace"
            || tool.starts_with("cairn_workspace")
            || tool.starts_with("mcp__cairn_workspace");
        let status = text("status");
        let failed = status == "failed"
            || item["exit_code"].as_i64().is_some_and(|code| code != 0)
            || present(item.get("error"))
            || item["result"]["isError"] == true;
        Some(Self {
            id: text("id"),
            kind: text("type"),
            parent: text("parent_id"),
            status,
            failed,
            workspace_tool,
            first: event.id,
            begins: event.kind == EventKind::ItemStarted,
        })
    }

    fn call(&self) -> bool {
        CALLS.contains(&self.kind.as_str()) && !self.id.is_empty()
    }
}

/// Engine turns and execution attempts scope reused item IDs.
fn turn_boundary(event: &Event) -> bool {
    matches!(
        event.kind,
        EventKind::TurnStarted | EventKind::TurnCompleted | EventKind::TurnFailed
    ) || (event.kind == EventKind::Status
        && event
            .payload
            .as_ref()
            .is_some_and(|payload| payload.get().contains("\"attempt\":true")))
}

/// Ends a run of finished work: the turn ended or the person wrote again.
fn work_ended(event: &Event) -> bool {
    matches!(
        event.kind,
        EventKind::TurnCompleted | EventKind::TurnFailed | EventKind::ChatUser
    )
}

/// Events a reader neither shows nor places: they never interrupt a run of calls.
fn unplaced(event: &Event) -> bool {
    matches!(event.kind, EventKind::ContextUsage | EventKind::Artifact)
}

fn started_at(event: &Event) -> i64 {
    event
        .payload
        .as_ref()
        .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
        .and_then(|payload| payload["item"]["started_at"].as_i64())
        .unwrap_or(event.created_at)
}

fn set_started_at(event: &mut Event, started_at: i64) {
    let Some(mut payload) = event
        .payload
        .as_ref()
        .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
    else {
        return;
    };
    if let Some(item) = payload.get_mut("item").and_then(Value::as_object_mut) {
        item.insert("started_at".into(), started_at.into());
        event.payload = Some(raw(&payload));
    }
}

/// What a page of summarized events is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Live updates: each subagent's latest step and message only.
    Live,
    /// An opening window or an older page: as live, with runs of finished calls folded.
    Window,
    /// Activity a reader opened: every step it asked for.
    Opened,
}

/// A page's summarized activity for a reader: each call's latest snapshot with its
/// start time and, depending on its shape, subagent steps and folded runs.
pub(crate) fn page(mut events: Vec<Event>, shape: Shape) -> Vec<Event> {
    // Readers summarize as they read, within their budget; a summary is unchanged.
    for event in &mut events {
        summarize(event);
    }
    let items: Vec<Option<Item>> = events.iter().map(Item::read).collect();
    let mut keep = vec![true; events.len()];
    // The kept snapshot's call, by index: when and at which event it started.
    let mut started: HashMap<usize, (i64, i64, bool)> = HashMap::new();

    // Newest first: the first step seen of a subagent and the first snapshot seen of
    // a call are the latest ones.
    let mut steps: HashSet<(String, String, bool)> = HashSet::new();
    let mut calls: HashMap<(String, String), usize> = HashMap::new();
    for index in (0..events.len()).rev() {
        let event = &events[index];
        if turn_boundary(event) {
            calls.clear();
            continue;
        }
        let Some(item) = &items[index] else {
            continue;
        };
        if !item.parent.is_empty() && shape != Shape::Opened {
            let message = item.kind == "subagent_message";
            keep[index] = steps.insert((event.chat_id.clone(), item.parent.clone(), message));
            continue;
        }
        if !item.call() {
            continue;
        }
        let key = (
            event.chat_id.clone(),
            format!("{}\n{}", item.parent, item.id),
        );
        if let Some(&latest) = calls.get(&key) {
            keep[index] = false;
            started.insert(
                latest,
                (
                    event.created_at,
                    event.id,
                    event.kind == EventKind::ItemStarted,
                ),
            );
        } else {
            calls.insert(key, index);
        }
    }

    let mut kept = Vec::new();
    for (index, ((mut event, mut item), keep)) in
        events.into_iter().zip(items).zip(keep).enumerate()
    {
        if !keep {
            continue;
        }
        if let Some(&(at, first, begins)) = started.get(&index) {
            set_started_at(&mut event, at);
            if let Some(item) = &mut item {
                item.first = first;
                item.begins = begins;
            }
        }
        kept.push((event, item));
    }
    if shape == Shape::Window {
        kept = fold_runs(kept);
    }
    kept.into_iter().map(|(event, _)| event).collect()
}

/// An opened folded run shows its own calls as they finished, from its first finished call
/// (`first`) on. A call that started within the range but finished elsewhere, alone or in
/// another folded run, shows at its own place instead.
pub(crate) fn finished_calls(events: Vec<Event>, first: i64) -> Vec<Event> {
    events
        .into_iter()
        .filter(|event| {
            event.id >= first
                && (event.kind == EventKind::ItemCompleted
                    || Item::read(event).is_none_or(|item| !item.call()))
        })
        .collect()
}

/// Gives a call the earliest start an opened range read of it, as `started_at`.
pub(crate) fn start_at_earliest(event: &mut Event, starts: &HashMap<String, i64>) {
    let Some(item) = Item::read(event).filter(Item::call) else {
        return;
    };
    let Some(&start) = starts.get(&item.id) else {
        return;
    };
    if start < started_at(event) {
        set_started_at(event, start);
    }
}

/// A finished call, which a run of finished work can fold. Engines record a tool call's
/// start: one whose start is not in the page started in an older page, which shows it
/// started or updated, so it stays here to complete it. Only a page reaching the turn
/// boundary can distinguish unstreamed Claude thinking from a completion on its own.
fn foldable(event: &Event, item: Option<&Item>, saw_boundary: bool) -> bool {
    event.kind == EventKind::ItemCompleted
        && item.is_some_and(|item| {
            let standalone = saw_boundary && item.kind == "reasoning" && item.first == event.id;
            (item.begins || standalone)
                && item.call()
                && item.parent.is_empty()
                && !item.failed
                && !item.workspace_tool
                && item.status != "in_progress"
        })
}

/// Replaces each run of at least `FOLD_MIN` finished calls that a later turn end or
/// message follows with one `activity.folded` event at the run's last event.
/// Steps of subagents and unplaced events inside a run stay where they are.
fn fold_runs(events: Vec<(Event, Option<Item>)>) -> Vec<(Event, Option<Item>)> {
    let Some(last_end) = events.iter().rposition(|(event, _)| work_ended(event)) else {
        return events;
    };
    let mut result: Vec<(Event, Option<Item>)> = Vec::with_capacity(events.len());
    // Calls of the current run, and events kept in place within it.
    let mut run: Vec<(Event, Option<Item>)> = Vec::new();
    let mut aside: Vec<(Event, Option<Item>)> = Vec::new();
    let flush = |result: &mut Vec<(Event, Option<Item>)>,
                 run: &mut Vec<(Event, Option<Item>)>,
                 aside: &mut Vec<(Event, Option<Item>)>| {
        let distinct: HashSet<&str> = run
            .iter()
            .filter_map(|(_, item)| item.as_ref().map(|item| item.id.as_str()))
            .collect();
        if distinct.len() < FOLD_MIN {
            let mut merged: Vec<(Event, Option<Item>)> =
                run.drain(..).chain(aside.drain(..)).collect();
            merged.sort_by_key(|(event, _)| event.id);
            result.extend(merged);
            return;
        }
        let count = distinct.len();
        let mut kinds: Map<String, Value> = Map::new();
        for (_, item) in run.iter() {
            if let Some(item) = item {
                let total = kinds.get(&item.kind).and_then(Value::as_u64).unwrap_or(0);
                kinds.insert(item.kind.clone(), (total + 1).into());
            }
        }
        let (first, _) = run.first().expect("a folded run has calls");
        // The range starts at the first snapshot of its calls, so opening it reads their starts.
        let from = run
            .iter()
            .filter_map(|(event, item)| item.as_ref().map(|item| item.first.min(event.id)))
            .min()
            .unwrap_or(first.id);
        let (last, _) = run.last().expect("a folded run has calls");
        // The earliest start among its calls, which need not be the first to finish.
        let started_at = run
            .iter()
            .map(|(event, _)| started_at(event))
            .min()
            .unwrap_or(first.created_at);
        let folded = Event {
            id: last.id,
            created_at: last.created_at,
            kind: EventKind::External(FOLDED.to_owned()),
            text: String::new(),
            payload: Some(raw(&json!({
                "from": from,
                "first": first.id,
                "to": last.id,
                "count": count,
                "startedAt": started_at,
                "kinds": kinds,
            }))),
            display_id: None,
            chat_id: last.chat_id.clone(),
            timeline: false,
        };
        run.clear();
        // Events kept in place after the run's last call follow the folded event.
        let start = result.len();
        result.append(aside);
        result.push((folded, None));
        result[start..].sort_by_key(|(event, _)| event.id);
    };
    let mut saw_boundary = false;
    for (index, (event, item)) in events.into_iter().enumerate() {
        saw_boundary = saw_boundary || turn_boundary(&event);
        if index < last_end && foldable(&event, item.as_ref(), saw_boundary) {
            run.push((event, item));
            continue;
        }
        let in_place =
            unplaced(&event) || item.as_ref().is_some_and(|item| !item.parent.is_empty());
        if in_place && !run.is_empty() && index < last_end {
            aside.push((event, item));
            continue;
        }
        flush(&mut result, &mut run, &mut aside);
        result.push((event, item));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: i64, kind: &str, payload: &Value) -> Event {
        Event {
            id,
            created_at: id * 1000,
            kind: EventKind::from_adapter(kind),
            text: String::new(),
            payload: Some(raw(payload)),
            display_id: None,
            chat_id: "run".into(),
            timeline: false,
        }
    }

    fn item(event: &Event) -> Value {
        serde_json::from_str::<Value>(event.payload.as_ref().unwrap().get()).unwrap()["item"]
            .clone()
    }

    fn command(id: i64, kind: &str, item_id: &str, exit_code: Option<i64>) -> Event {
        event(
            id,
            kind,
            &json!({"type": kind, "item": {
                "id": item_id, "type": "command_execution", "command": "cargo test",
                "aggregated_output": "x".repeat(10_000) + "\ntest result: ok\n",
                "exit_code": exit_code,
                "status": if kind == "item.completed" { "completed" } else { "in_progress" },
            }}),
        )
    }

    #[test]
    fn calls_arrive_summarized_and_replies_whole() {
        let mut run = command(1, "item.completed", "c", Some(0));
        summarize(&mut run);
        let summary = item(&run);
        assert!(summary.get("aggregated_output").is_none());
        assert_eq!(summary["output_tail"], "test result: ok");
        assert_eq!(summary["output_bytes"], 10_017);
        assert_eq!(summary["detail_omitted"], true);
        assert_eq!(summary["command"], "cargo test");

        let mut diff = event(
            2,
            "item.completed",
            &json!({"item": {"id": "f", "type": "file_change",
                "changes": [{"path": "a.rs", "kind": "update", "diff": "+a\n-b"}]}}),
        );
        summarize(&mut diff);
        assert_eq!(
            item(&diff)["changes"],
            json!([{"path": "a.rs", "kind": "update", "added": 1, "removed": 1}])
        );

        let mut tool = event(
            3,
            "item.completed",
            &json!({"item": {"id": "t", "type": "mcp_tool_call", "server": "s", "tool": "search",
                "arguments": {"query": "q"}, "result": {"content": [{"type": "text", "text": "r"}], "isError": true}}}),
        );
        summarize(&mut tool);
        assert_eq!(item(&tool)["result"], json!({"isError": true}));
        assert!(item(&tool).get("arguments").is_none());

        let mut subagent = event(
            4,
            "item.updated",
            &json!({"item": {"id": "s", "type": "subagent", "prompt": "p".repeat(2_000), "activity": "Reading"}}),
        );
        summarize(&mut subagent);
        assert_eq!(
            item(&subagent)["prompt"].as_str().unwrap().chars().count(),
            REPORT_CHARS + 1
        );
        assert_eq!(item(&subagent)["activity"], "Reading");

        let text = "a".repeat(5_000);
        let reply = event(
            5,
            "item.completed",
            &json!({"item": {"id": "m", "type": "agent_message", "text": text}}),
        );
        let mut summarized_reply = reply.clone();
        summarize(&mut summarized_reply);
        assert_eq!(
            summarized_reply.payload.unwrap().get(),
            reply.payload.unwrap().get()
        );

        let small = event(
            6,
            "item.completed",
            &json!({"item": {"id": "w", "type": "web_search", "query": "q"}}),
        );
        let mut unchanged = small.clone();
        summarize(&mut unchanged);
        assert_eq!(
            unchanged.payload.unwrap().get(),
            small.payload.unwrap().get()
        );
    }

    #[test]
    fn codex_command_summaries_omit_both_output_fields() {
        let output = "x".repeat(600);
        let command = crate::coding_agent::codex_process::chat_item(
            json!({
                "id": "c",
                "type": "commandExecution",
                "aggregatedOutput": output,
            }),
            false,
        );
        let mut run = event(1, "item.completed", &json!({ "item": command }));
        summarize(&mut run);
        let summary = item(&run);
        assert!(summary.get("aggregated_output").is_none());
        assert!(summary.get("aggregatedOutput").is_none());
        assert_eq!(summary["output_tail"], output_tail(&output));
        assert_eq!(summary["output_bytes"], 600);
        assert_eq!(summary["detail_omitted"], true);
    }

    #[test]
    fn live_pages_keep_each_calls_latest_snapshot_and_each_subagents_latest_step() {
        let step = |id, item_id: &str| {
            event(
                id,
                "item.completed",
                &json!({"item": {"id": item_id, "parent_id": "agent", "type": "command_execution", "command": "ls"}}),
            )
        };
        let message = event(
            5,
            "item.completed",
            &json!({"item": {"id": "m", "parent_id": "agent", "type": "subagent_message", "text": "Halfway"}}),
        );
        let events = vec![
            command(1, "item.started", "c", None),
            step(2, "s1"),
            step(3, "s2"),
            command(4, "item.completed", "c", Some(0)),
            message,
        ];
        let page = page(events, Shape::Live);
        let ids: Vec<i64> = page.iter().map(|event| event.id).collect();
        assert_eq!(ids, [3, 4, 5]);
        assert_eq!(item(&page[1])["started_at"], 1000);

        // A turn boundary scopes a reused item ID.
        let events = vec![
            command(1, "item.completed", "c", Some(0)),
            event(2, "turn.completed", &json!({})),
            command(3, "item.completed", "c", Some(0)),
        ];
        assert_eq!(super::page(events, Shape::Live).len(), 3);
    }

    #[test]
    fn opened_steps_keep_every_step() {
        let events = (1..=4)
            .map(|id| {
                event(
                    id,
                    "item.completed",
                    &json!({"item": {"id": format!("s{id}"), "parent_id": "agent", "type": "command_execution"}}),
                )
            })
            .collect();
        assert_eq!(page(events, Shape::Opened).len(), 4);
    }

    #[test]
    fn finished_runs_of_a_finished_turn_fold() {
        let step = |id, item_id: &str| {
            event(
                id,
                "item.completed",
                &json!({"item": {"id": item_id, "parent_id": "agent", "type": "command_execution"}}),
            )
        };
        let mut events = vec![
            event(1, "chat.user", &json!({})),
            command(2, "item.started", "c0", None),
            command(3, "item.completed", "c0", Some(0)),
            step(4, "x"),
        ];
        for (call, id) in (1..=4).zip([5, 7, 9, 11]) {
            events.push(command(id, "item.started", &format!("c{call}"), None));
            events.push(command(
                id + 1,
                "item.completed",
                &format!("c{call}"),
                Some(0),
            ));
        }
        events.push(step(13, "y"));
        events.push(command(14, "item.completed", "failed", Some(1)));
        // Calls that started in an older page stay to complete it.
        for id in 15..=16 {
            events.push(command(id, "item.completed", &format!("c{id}"), Some(0)));
        }
        events.push(event(17, "turn.completed", &json!({})));
        for id in 18..=21 {
            events.push(command(id, "item.started", &format!("c{id}"), None));
        }
        let page = page(events, Shape::Window);
        let kinds: Vec<(i64, &str)> = page
            .iter()
            .map(|event| (event.id, event.kind.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                (1, "chat.user"),
                (12, FOLDED),
                (13, "item.completed"),
                (14, "item.completed"),
                (15, "item.completed"),
                (16, "item.completed"),
                (17, "turn.completed"),
                (18, "item.started"),
                (19, "item.started"),
                (20, "item.started"),
                (21, "item.started"),
            ]
        );
        let folded: Value = serde_json::from_str(page[1].payload.as_ref().unwrap().get()).unwrap();
        assert_eq!(
            folded,
            json!({"from": 2, "first": 3, "to": 12, "count": 5, "startedAt": 2000, "kinds": {"command_execution": 5}})
        );
    }

    #[test]
    fn a_folded_run_starts_at_its_first_calls_start_and_opens_finished_calls_only() {
        let events = vec![
            event(1, "chat.user", &json!({})),
            command(2, "item.started", "a", None),
            command(3, "item.started", "late", None),
            command(4, "item.started", "b", None),
            command(5, "item.started", "c", None),
            command(6, "item.completed", "a", Some(0)),
            command(7, "item.completed", "b", Some(0)),
            command(8, "item.completed", "c", Some(0)),
            command(9, "item.completed", "late", Some(1)),
            event(10, "turn.completed", &json!({})),
        ];
        let window = page(events.clone(), Shape::Window);
        let folded: Value =
            serde_json::from_str(window[1].payload.as_ref().unwrap().get()).unwrap();
        assert_eq!(
            (folded["from"].clone(), folded["to"].clone()),
            (json!(2), json!(8))
        );
        assert_eq!(folded["startedAt"], 2000);

        // Opening reads (from - 1, to + 1): the late call's start shows at its own place.
        assert_eq!(folded["first"], 6);
        let opened = finished_calls(page(events[1..8].to_vec(), Shape::Opened), 6);
        assert_eq!(
            opened.iter().map(|event| event.id).collect::<Vec<_>>(),
            [6, 7, 8]
        );
        assert_eq!(item(&opened[0])["started_at"], 2000);
    }

    #[test]
    fn a_file_change_leaves_whole_file_contents_out() {
        let mut change = event(
            1,
            "item.completed",
            &json!({"item": {"id": "f", "type": "file_change", "changes": [
                {"path": "a.rs", "kind": "add", "content": "x".repeat(10_000)}
            ]}}),
        );
        summarize(&mut change);
        assert_eq!(
            item(&change)["changes"],
            json!([{"path": "a.rs", "kind": "add"}])
        );
        assert_eq!(item(&change)["detail_omitted"], true);
    }

    #[test]
    fn increment_and_decrement_lines_count_as_changes() {
        let diff = "--- a/main.c\n+++ b/main.c\n@@ -1 +1,2 @@\n---i;\n+++i;\n+++ j;\n---\ta/next\n+++\tb/next";
        assert_eq!(diff_counts(diff), (2, 1));
    }

    #[test]
    fn a_file_change_keeps_its_line_counts() {
        let mut diff = event(
            1,
            "item.completed",
            &json!({"item": {"id": "f", "type": "file_change", "changes": [
                {"path": "a.rs", "kind": "update", "diff": "--- a/a.rs\n+++ b/a.rs\n@@\n+one\n+two\n-three\n same"}
            ]}}),
        );
        summarize(&mut diff);
        assert_eq!(
            item(&diff)["changes"],
            json!([{"path": "a.rs", "kind": "update", "added": 2, "removed": 1}])
        );

        let mut long = command(2, "item.completed", "c", Some(0));
        let mut payload: Value =
            serde_json::from_str(long.payload.as_ref().unwrap().get()).unwrap();
        payload["item"]["command"] = "x".repeat(1_500).into();
        long.payload = Some(raw(&payload));
        summarize(&mut long);
        assert_eq!(
            item(&long)["command"].as_str().unwrap().chars().count(),
            COMMAND_CHARS + 1
        );
    }

    #[test]
    fn opening_a_folded_run_returns_its_own_calls_only() {
        let mut events = vec![
            event(1, "chat.user", &json!({})),
            command(2, "item.started", "long", None),
        ];
        for (id, call) in [(4, "x"), (6, "y"), (8, "z")] {
            events.push(command(id - 1, "item.started", call, None));
            events.push(command(id, "item.completed", call, Some(0)));
        }
        events.push(command(9, "item.completed", "failed", Some(1)));
        events.push(command(10, "item.started", "a", None));
        events.push(command(11, "item.started", "b", None));
        events.push(command(12, "item.completed", "long", Some(0)));
        events.push(command(13, "item.completed", "a", Some(0)));
        events.push(command(14, "item.completed", "b", Some(0)));
        events.push(event(15, "turn.completed", &json!({})));
        let window = page(events.clone(), Shape::Window);
        let folds: Vec<Value> = window
            .iter()
            .filter(|event| event.kind.as_str() == FOLDED)
            .map(|event| serde_json::from_str(event.payload.as_ref().unwrap().get()).unwrap())
            .collect();
        assert_eq!(folds.len(), 2);
        let second = &folds[1];
        assert_eq!(
            (
                second["from"].clone(),
                second["first"].clone(),
                second["to"].clone()
            ),
            (json!(2), json!(12), json!(14))
        );

        // Reading from its earliest start does not return the first run's calls.
        let range = events[1..14].to_vec();
        let opened = finished_calls(page(range, Shape::Opened), 12);
        assert_eq!(
            opened.iter().map(|event| event.id).collect::<Vec<_>>(),
            [12, 13, 14]
        );
        assert_eq!(item(&opened[0])["started_at"], 2000);
    }

    #[test]
    fn claude_thinking_folds_with_the_calls_around_it() {
        let thinking = |id| {
            event(
                id,
                "item.completed",
                &json!({"item": {"id": format!("t{id}"), "type": "reasoning", "text": "Next"}}),
            )
        };
        let mut events = vec![
            event(1, "chat.user", &json!({})),
            event(2, "turn.started", &json!({})),
        ];
        for (call, id) in [("bash", 3), ("read", 6), ("edit", 9)] {
            events.push(thinking(id));
            events.push(command(id + 1, "item.started", call, None));
            events.push(command(id + 2, "item.completed", call, Some(0)));
        }
        events.push(event(12, "turn.completed", &json!({})));
        let window = page(events, Shape::Window);
        let kinds: Vec<&str> = window.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["chat.user", "turn.started", FOLDED, "turn.completed"]
        );
        let folded: Value =
            serde_json::from_str(window[2].payload.as_ref().unwrap().get()).unwrap();
        assert_eq!(folded["count"], 6);
        assert_eq!(folded["startedAt"], 3000);
    }

    #[test]
    fn a_reasoning_completion_at_the_page_boundary_stays_visible() {
        let thinking = json!({ "item": {
            "id": "assistant-reasoning-1",
            "type": "reasoning",
            "text": "Next",
        }});
        let events = vec![
            event(1, "item.started", &thinking),
            event(2, "item.completed", &thinking),
            command(3, "item.started", "a", None),
            command(4, "item.completed", "a", Some(0)),
            command(5, "item.started", "b", None),
            command(6, "item.completed", "b", Some(0)),
            event(7, "turn.completed", &json!({})),
        ];
        let split = page(events[1..].to_vec(), Shape::Window);
        assert_eq!(
            split.iter().map(|event| event.id).collect::<Vec<_>>(),
            [2, 4, 6, 7]
        );

        let whole = page(events, Shape::Window);
        assert_eq!(whole[0].kind.as_str(), FOLDED);
        let folded: Value = serde_json::from_str(whole[0].payload.as_ref().unwrap().get()).unwrap();
        assert_eq!(folded["startedAt"], 1000);
    }

    #[test]
    fn a_call_whose_start_is_in_an_older_page_never_folds() {
        let update = |id, call: &str| {
            event(
                id,
                "item.updated",
                &json!({"item": {"id": call, "type": "command_execution", "command": "ls", "status": "in_progress"}}),
            )
        };
        let streamed = |id, kind: &str| {
            event(
                id,
                kind,
                &json!({"item": {"id": "think", "type": "reasoning", "text": "Next"}}),
            )
        };
        let mut events = vec![event(1, "chat.user", &json!({})), update(2, "split")];
        for (call, id) in [("a", 3), ("b", 5)] {
            events.push(command(id, "item.started", call, None));
            events.push(command(id + 1, "item.completed", call, Some(0)));
        }
        events.push(command(7, "item.completed", "split", Some(0)));
        // Thinking streamed from an older page, then completed here.
        events.push(streamed(8, "item.updated"));
        events.push(streamed(9, "item.completed"));
        events.push(event(10, "turn.completed", &json!({})));
        let window = page(events, Shape::Window);
        assert!(window.iter().all(|event| event.kind.as_str() != FOLDED));
        assert!(window.iter().any(|event| event.id == 7));
    }
}
