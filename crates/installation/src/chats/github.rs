//! Shared conversation links and private, account-scoped GitHub reminders.
//! Only the ordinary durable wakeup can continue a conversation.
pub(crate) mod automatic;

use super::*;
use crate::{
    conversation_writers::{self, EntryWriter},
    native::policy::Origin,
    plugins::conditions::{self, ObservationSource},
    waits,
};
pub use automatic::{Branch, discover};
use cairn_contracts::{
    ChatWakeup, GithubLink, GithubLinks, GithubProject, ListGithubLinksInput,
    UpdateGithubLinksInput, WaitCondition, WaitMemberProgress,
};
use futures_util::{StreamExt, stream};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

const LINKS: &str = "github-link:";
const HIDDEN: &str = "github-hidden:";
const DUE: &str = "github-due:";
const WAKE: &str = "github-follow:";

#[derive(Default, Deserialize, Serialize)]
struct Reminder {
    member: bool,
    events: Vec<String>,
    alerts: Vec<String>,
    unconfirmed: BTreeSet<String>,
}

#[derive(Deserialize, Serialize)]
struct Link {
    item: GithubLink,
    baseline: Value,
    source: Option<ObservationSource>,
    grant: String,
    reminders: BTreeMap<String, Reminder>,
    revision: String,
    next: Option<i64>,
    wakeup: Option<String>,
    waiting_member: Option<String>,
    // A one-shot shared read has its own requesters. An empty string
    // represents an owner or the installation, never a member account.
    pending: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    refreshing: bool,
    // Independent of the latest summary and any person's reminder cursor.
    reported: BTreeMap<String, BTreeSet<String>>,
    // Belongs to wakeup. Cancellation or replacement discards these identities.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ready_reports: BTreeMap<String, BTreeSet<String>>,
}

fn key(chat: &str, project: &str, kind: &str, number: i32, repository: &str) -> String {
    format!(
        "{LINKS}{chat}:{project}:{kind}:{number}:{}",
        repository.to_ascii_lowercase()
    )
}

fn request_key(db: &Db<'_>, run: &Value, request: &Value) -> Result<String> {
    let repo = repository(db, run, request)?;
    Ok(key(
        text(run, "chatId"),
        text(request, "projectId"),
        text(request, "kind"),
        request["number"].as_i64().unwrap_or_default() as i32,
        &repo,
    ))
}

fn condition(project: &str, kind: &str, number: i32) -> Value {
    json!({
        "type": "github_follow",
        "pluginId": "github",
        "projectId": project,
        "kind": kind,
        "number": number,
    })
}

fn repository(db: &Db<'_>, run: &Value, request: &Value) -> Result<String> {
    waits::access(db, run, request)?;
    let project = required(db.project(text(request, "projectId"))?, "Project not found")?;
    let repo = conditions::github_repository(&project.origin).filter(|name| {
        name.split('/').count() == 2
            && name.split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && part.len() <= 100
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            })
    });
    repo.ok_or_else(|| Error::bad("Choose an authorized github.com project."))
}

impl Link {
    fn request(&self) -> Value {
        let item = &self.item;
        let mut request = condition(&item.project_id, &item.kind, item.number);
        if self.baseline.is_object() {
            request["baseline"] = self.baseline.clone();
        }
        request
    }

    fn authorize(&self, db: &Db<'_>, run: &Value) -> Result<()> {
        let request = self.request();
        if self.grant != conditions::github_grant(db, run)?
            || run["chatId"] != self.item.chat_id
            || repository(db, run, &request)? != self.item.repository
        {
            return Err(Error::forbidden("The GitHub project changed."));
        }
        if let Some(source) = &self.source {
            source.authorize(db, run, &request)?;
        }
        Ok(())
    }

    fn save(&mut self, db: &Db<'_>, key: &str, next: Option<i64>) -> Result<()> {
        self.unschedule(db, key)?;
        self.revision = id();
        self.next = next;
        self.refreshing &= !self.pending.is_empty() && next.is_some();
        if let Some(at) = next {
            db.set_as(&format!("{DUE}{at:015}:{key}"), &key, None)?;
        }
        db.set_as(key, self, None)
    }

    fn unschedule(&self, db: &Db<'_>, key: &str) -> Result<()> {
        if let Some(at) = self.next {
            db.delete(&format!("{DUE}{at:015}:{key}"))?;
        }
        Ok(())
    }

    fn visible(mut self, account: Option<&str>, available: bool) -> GithubLink {
        let item = &mut self.item;
        if let Some(person) = account.and_then(|account| self.reminders.remove(account)) {
            item.events = person.events;
            if available {
                item.alerts = person.alerts;
            }
        }
        item.unavailable |= !available;
        if item.unavailable || item.checks.as_deref() != Some("success") {
            item.alerts.retain(|name| name != "success");
        }
        if item.unavailable {
            // Both clients use an undated unknown item while waiting for
            // the first usable observation. A manual retry has that same
            // shape until it completes. Never expose a stale head.
            item.observed_at = None;
            if available && self.refreshing {
                item.unavailable = false;
            }
            item.status = "unknown".into();
            item.head_sha = None;
            item.review = None;
            item.checks = None;
            item.mergeable = None;
            item.blocking.clear();
        }
        self.item
    }
}

pub(crate) fn list(
    db: &Db<'_>,
    input: &ListGithubLinksInput,
    reader: Option<&str>,
    member: Option<&str>,
) -> Result<GithubLinks> {
    let chat = input.chat_id.as_ref().map(ToString::to_string);
    let alerts = input.alerts_only.unwrap_or(false);
    if chat.is_none() && !alerts && (input.repository.is_none() || input.number.is_none()) {
        return Err(Error::bad(
            "Choose a conversation, a repository and number, or personal alerts.",
        ));
    }
    let mut projects = Vec::new();
    if let Some(chat) = &chat {
        require_live(&conversation(db, chat)?)?;
        if let Some(account) = member {
            crate::agent_access::authorize_member_chat_in(db, account, chat)?;
        }
        if let Some(run) = db.run(chat)? {
            for project in crate::project_workspaces::catalog(&run) {
                let project_id = text(&project, "id").to_owned();
                if let Ok(repository) = repository(db, &run, &condition(&project_id, "pull", 1)) {
                    projects.push(GithubProject {
                        project_id,
                        repository,
                    });
                }
            }
        }
    }

    let prefix = chat.map_or_else(|| LINKS.to_owned(), |id| format!("{LINKS}{id}:"));
    let mut links = Vec::new();
    for (_, link) in db.keys_as::<Link>(&prefix)? {
        let item = &link.item;
        if input
            .repository
            .as_ref()
            .is_some_and(|name| !name.eq_ignore_ascii_case(&item.repository))
            || input.number.is_some_and(|n| n != item.number)
            || (alerts
                && reader
                    .and_then(|a| link.reminders.get(a))
                    .is_none_or(|r| r.alerts.is_empty()))
        {
            continue;
        }
        if member.is_some_and(|a| {
            crate::agent_access::authorize_member_chat_in(db, a, &item.chat_id).is_err()
        }) {
            continue;
        }
        if !db
            .conversation(&item.chat_id)?
            .is_some_and(|c| c.lifecycle == ConversationLifecycle::Active)
        {
            continue;
        }
        let available = db
            .run(&item.chat_id)?
            .is_some_and(|run| link.authorize(db, &run).is_ok());
        let item = link.visible(reader, available);
        if !alerts || !item.alerts.is_empty() {
            links.push(item);
        }
    }
    Ok(GithubLinks { links, projects })
}

fn create(
    db: &Db<'_>,
    run: &Value,
    project: &str,
    kind: &str,
    number: i32,
    inferred: bool,
    member: Option<&str>,
) -> Result<()> {
    let chat = text(run, "chatId");
    let repository = repository(db, run, &condition(project, kind, number))?;
    let key = key(chat, project, kind, number, &repository);
    let hidden = format!("{HIDDEN}{key}");
    // Dismissals follow the repository even when a different authorized
    // checkout of the same repository supplies the next inference.
    if inferred {
        let suffix = format!(":{kind}:{number}:{}", repository.to_ascii_lowercase());
        if db
            .keys(&format!("{HIDDEN}{LINKS}{chat}:"))?
            .iter()
            .any(|(stored, _)| stored.ends_with(&suffix))
        {
            return Ok(());
        }
    }
    if let Some(link) = db.kv_as::<Link>(&key)? {
        return link.authorize(db, run);
    }
    db.delete(&hidden)?;
    new_link(db, run, project, kind, number, repository, member)?.save(db, &key, Some(now()))
}

fn new_link(
    db: &Db<'_>,
    run: &Value,
    project: &str,
    kind: &str,
    number: i32,
    repository: String,
    member: Option<&str>,
) -> Result<Link> {
    let chat = text(run, "chatId");
    let item = GithubLink {
        chat_id: chat.to_owned(),
        project_id: project.to_owned(),
        repository,
        kind: kind.to_owned(),
        number,
        status: "unknown".into(),
        unavailable: false,
        head_sha: None,
        review: None,
        mergeable: None,
        checks: None,
        observed_at: None,
        blocking: Vec::new(),
        events: Vec::new(),
        alerts: Vec::new(),
    };
    Ok(Link {
        item,
        baseline: Value::Null,
        source: None,
        grant: conditions::github_grant(db, run)?,
        reminders: BTreeMap::new(),
        revision: id(),
        next: None,
        wakeup: None,
        waiting_member: None,
        pending: BTreeSet::from([member.unwrap_or_default().to_owned()]),
        refreshing: false,
        reported: BTreeMap::new(),
        ready_reports: BTreeMap::new(),
    })
}

/// Infer from an explicit project-bound wait. A pasted URL in an untrusted
/// comment or tool result must never schedule network access.
pub(crate) fn infer(db: &Db<'_>, run: &Value, member: &WaitCondition) -> Result<()> {
    let WaitCondition::Plugin {
        plugin_id,
        condition_type,
        project_id: Some(project),
        input,
    } = member
    else {
        return Ok(());
    };
    if plugin_id != "github" {
        return Ok(());
    }
    let (kind, number) = match condition_type.as_str() {
        "github_pr_checks" => ("pull", input.0.get("prNumber")),
        "github_follow" => (
            input.0.get("kind").and_then(Value::as_str).unwrap_or(""),
            input.0.get("number"),
        ),
        _ => return Ok(()),
    };
    if let Some(number) = number
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        && matches!(kind, "pull" | "issue")
        && number > 0
        && let Err(error) = create(db, run, project, kind, number, true, None)
        && error.status >= 500
    {
        return Err(error);
    }
    Ok(())
}

pub(crate) fn clear(db: &Db<'_>, chat: &str) -> Result<()> {
    db.delete(&binding_key(chat))?;
    db.delete(&staged_key(chat))?;
    // Include expired rows that have not yet been collected. Replaced
    // wakeups and completed groups can still have private cursors.
    for prefix in [
        format!("github-read:{chat}:"),
        format!("github-cursor:{chat}:"),
    ] {
        db.0.execute(
            "DELETE FROM kv WHERE key>=?1 AND key<?2",
            rusqlite::params![prefix, format!("{prefix}\u{10ffff}")],
        )?;
    }
    for (key, link) in db.keys_as::<Link>(&format!("{LINKS}{chat}:"))? {
        link.unschedule(db, &key)?;
        db.delete(&key)?;
    }
    for (key, _) in db.keys(&format!("{HIDDEN}{LINKS}{chat}:"))? {
        db.delete(&key)?;
    }
    Ok(())
}

/// Agent and membership revocation invalidate in-flight probes in the same
/// transaction. A later re-grant must not resurrect a previous subscription.
pub(crate) fn revoke_member(db: &Db<'_>, account: &str) -> Result<()> {
    for (key, mut link) in db.keys_as::<Link>(LINKS)? {
        revoke_if_unauthorized(db, &key, &mut link, account)?;
    }
    Ok(())
}

/// Detachment removes access through the requester's agent even though
/// the member still belongs to the installation and retains their grants.
pub(crate) fn detached(db: &Db<'_>, chat: &str) -> Result<()> {
    for (key, mut link) in db.keys_as::<Link>(&format!("{LINKS}{chat}:"))? {
        let accounts = link
            .reminders
            .iter()
            .filter_map(|(account, reminder)| reminder.member.then_some(account))
            .chain(link.pending.iter().filter(|account| !account.is_empty()))
            .chain(link.waiting_member.iter())
            .cloned()
            .collect::<BTreeSet<_>>();
        for account in accounts {
            revoke_if_unauthorized(db, &key, &mut link, &account)?;
        }
    }
    Ok(())
}

fn revoke_if_unauthorized(db: &Db<'_>, key: &str, link: &mut Link, account: &str) -> Result<()> {
    let reminder = link.reminders.get(account).is_some_and(|r| r.member);
    let waiting = link.waiting_member.as_deref() == Some(account);
    let pending = link.pending.contains(account);
    if (!reminder && !waiting && !pending)
        || crate::agent_access::authorize_member_chat_in(db, account, &link.item.chat_id).is_ok()
    {
        return Ok(());
    }
    if reminder {
        link.reminders.remove(account);
    }
    if pending {
        link.pending.remove(account);
        if link.pending.is_empty() && link.item.observed_at.is_none() {
            link.item.unavailable = true;
        }
    }
    if waiting {
        if let Some(mut chat) = db.conversation(&link.item.chat_id)?
            && chat
                .wakeup
                .as_ref()
                .is_some_and(|w| Some(&w.id) == link.wakeup.as_ref())
        {
            chat.wakeup = None;
            db.save_conversation(&chat)?;
        }
        link.ready_reports.clear();
        link.wakeup = None;
        link.waiting_member = None;
    }
    let next = if !link.pending.is_empty()
        || link
            .reminders
            .values()
            .any(|person| !person.events.is_empty())
    {
        link.next
    } else {
        None
    };
    link.save(db, key, next)
}

fn selection(input: &UpdateGithubLinksInput) -> Result<Vec<String>> {
    let mut events = required(input.events.clone(), "Choose GitHub events.")?;
    events.sort();
    events.dedup();
    for event in &events {
        let supported = match event.as_str() {
            "comments" | "closed" => true,
            "reopened" => input.kind == "issue",
            "reviews" | "failures" | "success" | "conflicts" | "merged" | "approval_required"
            | "queue" => input.kind == "pull",
            _ => false,
        };
        if !supported {
            return Err(Error::bad("Invalid event for this GitHub item."));
        }
    }
    Ok(events)
}

fn initial_events(item: &GithubLink) -> Vec<&'static str> {
    let mut current = Vec::new();
    for blocker in &item.blocking {
        match blocker.as_str() {
            "conflicting" | "behind" => current.push("conflicts"),
            "failure" | "cancelled" => current.push("failures"),
            "changes_requested" => current.push("reviews"),
            "approval_required" | "review_required" => current.push("approval_required"),
            _ => {}
        }
    }
    current
}

/// Account reminders compare consecutive trusted observations of the link.
/// A wait may have a different selection or an arbitrary caller baseline.
/// Neither the wait's triggers nor its delivery history belong to a person.
fn reminder_changed(previous: &Value, current: &Value, item: &GithubLink, event: &str) -> bool {
    let open = item.status == "open";
    let new_head = previous["headSha"] != current["headSha"];
    let added = |field: &str, suffix: &str| {
        let prior = if suffix == ":ACTION_REQUIRED" && previous["reportedActions"].is_array() {
            &previous["reportedActions"]
        } else {
            &previous[field]
        };
        current[field].as_array().into_iter().flatten().any(|id| {
            id.as_str().is_some_and(|id| id.ends_with(suffix))
                && (new_head || !prior.as_array().is_some_and(|ids| ids.contains(id)))
        })
    };
    let transition = |field: &str| {
        current[field].as_str().is_some_and(|id| !id.is_empty())
            && previous[field] != current[field]
    };
    match event {
        "closed" | "merged" => item.status == event && previous["status"] != event,
        "reopened" => open && (previous["status"] == "closed" || transition("reopened")),
        "comments" => {
            ["comments", "reviewComments"].iter().any(|field| {
                let before = &previous[*field];
                let after = &current[*field];
                // A bot-only window can advance time without a human post.
                after["ids"].as_array().into_iter().flatten().any(|id| {
                    text(after, "at") > text(before, "at")
                        || (after["at"] == before["at"]
                            && !before["ids"].as_array().is_some_and(|ids| ids.contains(id)))
                })
            })
        }
        _ if !open => false,
        "queue" => current["queued"] == false && (previous["queued"] == true || transition("exit")),
        "success" => {
            item.checks.as_deref() == Some("success")
                && (new_head || previous["checks"] != "success")
        }
        "conflicts" => {
            initial_events(item).contains(&"conflicts")
                && (new_head || previous["mergeable"] != current["mergeable"])
        }
        "failures" => item.checks.as_deref() != Some("unknown") && added("failures", ""),
        "approval_required" => {
            (current["review"] == "review_required"
                && (new_head || previous["review"] != current["review"]))
                || (item.checks.as_deref() != Some("unknown")
                    && added("failures", ":ACTION_REQUIRED"))
        }
        "reviews" => {
            let withdrawn = !new_head
                && current["opinionsComplete"] == true
                && previous["opinions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|id| {
                        id.as_str().is_some_and(|id| id.ends_with(":APPROVED"))
                            && !current["opinions"]
                                .as_array()
                                .is_some_and(|ids| ids.contains(id))
                    });
            withdrawn
                || added("opinions", "")
                || ((new_head || previous["review"] != current["review"])
                    && (matches!(
                        item.review.as_deref(),
                        Some("approved" | "changes_requested")
                    ) || (!new_head && previous["review"] == "approved")))
        }
        _ => false,
    }
}

fn unconfirmed(item: &GithubLink, event: &str) -> bool {
    match event {
        "failures" | "approval_required" => item.checks.as_deref() == Some("unknown"),
        "conflicts" => {
            item.mergeable.as_deref() == Some("unknown")
                && !item.blocking.iter().any(|b| b == "behind")
        }
        _ => false,
    }
}

/// Seed the private cursor with only the blockers already delivered. A new
/// blocker can disappear between scheduling and the first read. Its arrival
/// must not reactivate an older blocker that never went away.
fn prepare_rearm(baseline: &mut Value, reported: &BTreeMap<String, BTreeSet<String>>) {
    baseline["watching"] = json!(reported.keys().collect::<Vec<_>>());
    if let Some(ids) = reported.get("reviews")
        && let Some(opinions) = baseline["opinions"].as_array_mut()
    {
        opinions.retain(|opinion| {
            opinion
                .as_str()
                .is_some_and(|id| !id.ends_with(":CHANGES_REQUESTED") || ids.contains(id))
        });
    }

    if let Some(ids) = reported.get("failures") {
        baseline["failures"] = json!(ids);
    }
    if let Some(ids) = reported.get("approval_required") {
        if baseline["review"] == "review_required" && !ids.contains("review_required") {
            baseline["review"] = Value::Null;
        }
        // ACTION_REQUIRED is both a failure and an approval request. The
        // two selections may have been delivered on different turns.
        if blocker_ids(baseline, "approval_required") != *ids {
            baseline["reportedActions"] = json!(
                ids.iter()
                    .filter(|id| id.ends_with(":ACTION_REQUIRED"))
                    .collect::<Vec<_>>()
            );
        }
    }
}

fn schedule(
    db: &Db<'_>,
    link: &mut Link,
    input: &UpdateGithubLinksInput,
    run: &Value,
    origin: &Origin,
) -> Result<()> {
    let events = selection(input)?;
    let seconds = i64::from(input.timeout_seconds.unwrap_or_default());
    if events.is_empty() || !(1..=86400).contains(&seconds) {
        return Err(Error::bad(
            "Choose events and a timeout from 1 to 86400 seconds.",
        ));
    }
    let item = &link.item;
    let mut chat = conversation(db, &item.chat_id)?;
    if item.unavailable
        || !link.baseline.is_object()
        || (item.kind == "pull"
            && (item.status != "open"
                || item.head_sha.is_none()
                || input.head_sha != item.head_sha))
    {
        return Err(Error::conflict(
            "Refresh this GitHub link and verify its current head.",
        ));
    }
    if chat.wakeup.is_some()
        || chat.paused
        || chat.environment_expired
        || follows_plan(run)
        || db.has_pending_messages(&chat.id)?
        || db.has_open_questions(&chat.id)?
        || !waits::execution_id(run).is_string()
    {
        return Err(Error::conflict(
            "Wait requires an idle, successful conversation without another wait.",
        ));
    }
    let mut request = link.request();
    prepare_rearm(&mut request["baseline"], &link.reported);
    request["events"] = json!(events);
    if let Some(sha) = &item.head_sha {
        request["headSha"] = sha.clone().into();
    }
    let time = now();
    let wakeup_id = format!("{WAKE}{}", id());
    let deadline = time + seconds * 1000;
    let mut condition = waits::condition_from_wire(&request)?;
    for (key, baseline) in take_cursors(&chat.id, &wakeup_id, &mut condition)? {
        db.set(&key, &baseline, Some(deadline))?;
    }
    let wakeup = ChatWakeup {
        id: wakeup_id,
        message_id: waits::execution_id(run).as_str().map(str::to_owned),
        reason: format!(
            "Check GitHub {} #{} for {}. Reconcile remote effects and verify the exact head before acting.",
            item.repository,
            item.number,
            events.join(", ")
        ),
        seconds,
        created_at: time,
        wake_at: deadline,
        condition: Some(condition),
        time_condition: None,
        members: None,
        progress: WaitMemberProgress {
            next_check_at: Some(time),
            ..WaitMemberProgress::default()
        },
    };
    chat.wakeup = Some(wakeup.clone());
    if !continuation::resumable(&chat, Some(run)) {
        return Err(Error::conflict(
            "Only a successful turn can resume from a wait.",
        ));
    }
    conversation_writers::record_entry(db, &chat.id, &EntryWriter::of(origin))?;
    link.ready_reports.clear();
    link.wakeup = Some(wakeup.id.clone());
    chat.updated_at = time;
    db.save_conversation(&chat)?;
    db.event(
        &chat.id,
        &EventKind::ChatWait,
        &wakeup.reason,
        Some(&serde_json::to_value(&wakeup)?),
    )?;
    Ok(())
}

pub(crate) fn followed(condition: &WaitCondition) -> bool {
    matches!(condition, WaitCondition::Plugin { plugin_id, condition_type, .. }
        if plugin_id == "github" && condition_type == "github_follow")
}

fn checks_only(condition: &WaitCondition) -> bool {
    matches!(condition, WaitCondition::Plugin { plugin_id, condition_type, .. }
        if plugin_id == "github" && condition_type == "github_pr_checks")
}

fn matches_item(request: &Value, item: &GithubLink) -> bool {
    if request["type"] == "github_pr_checks" {
        item.kind == "pull" && request["prNumber"] == item.number
    } else {
        request["kind"] == item.kind && request["number"] == item.number
    }
}

/// A group observes each GitHub item once. Otherwise separate observations
/// could settle different event selections against contradictory PR heads.
pub(crate) fn distinct_targets(db: &Db<'_>, run: &Value, group: &[WaitCondition]) -> Result<()> {
    let mut targets = BTreeSet::new();
    for member in group
        .iter()
        .filter(|member| followed(member) || checks_only(member))
    {
        let request = waits::condition_wire(member);
        let name = repository(db, run, &request)?.to_ascii_lowercase();
        let number = if checks_only(member) {
            &request["prNumber"]
        } else {
            &request["number"]
        };
        if !targets.insert((name, number.as_i64())) {
            return Err(Error::bad(
                "Use one condition per GitHub repository and number. Combine selected events in github_follow.",
            ));
        }
    }
    Ok(())
}

fn cursor_key(chat: &str, wakeup: &str, condition: &WaitCondition) -> Result<String> {
    let digest = crate::auth::hex_digest(&serde_json::to_string(condition)?);
    Ok(format!("github-cursor:{chat}:{wakeup}:{digest}"))
}

/// Validate every follow request before the group can create links. Only
/// the first four plugins are invoked synchronously during registration.
fn validate_follow(request: &Value) -> Result<()> {
    let pull = request["kind"] == "pull";
    let pinned = request["headSha"].is_string();
    if !pull && pinned {
        return Err(Error::conflict("An issue has no head SHA."));
    }
    let Some(events) = request["events"].as_array() else {
        return Ok(());
    };
    let baseline = &request["baseline"];
    if !baseline.is_object() || (pull && !pinned) {
        return Err(Error::conflict(
            "Supply a GitHub baseline and the full PR head SHA to wait for changes.",
        ));
    }
    for event in events.iter().filter_map(Value::as_str) {
        if (pull && event == "reopened")
            || (!pull && !matches!(event, "comments" | "closed" | "reopened"))
        {
            return Err(Error::conflict(
                "Choose events supported by this GitHub item.",
            ));
        }
        if event == "comments"
            && (!baseline["comments"].is_object()
                || (pull && !baseline["reviewComments"].is_object()))
        {
            return Err(Error::conflict(
                "Read the current GitHub comments baseline before waiting for new comments.",
            ));
        }
    }
    Ok(())
}

/// Wait conditions are copied into public history and group results. Keep only
/// a stable digest there, and key each private cursor by that public condition.
pub(crate) fn take_cursors(
    chat: &str,
    wakeup: &str,
    condition: &mut WaitCondition,
) -> Result<Vec<(String, Value)>> {
    let members = match condition {
        WaitCondition::Group { conditions, .. } => conditions.as_mut_slice(),
        single => std::slice::from_mut(single),
    };
    let mut cursors = Vec::new();
    for member in members {
        if !followed(member) {
            continue;
        }
        validate_follow(&waits::condition_wire(member))?;
        if let WaitCondition::Plugin { input, .. } = member
            && let Some(baseline) = input.0.get_mut("baseline")
            && baseline.is_object()
        {
            baseline.sort_all_objects();
            let digest = crate::auth::hex_digest(&baseline.to_string());
            let cursor = std::mem::replace(baseline, digest.into());
            cursors.push((cursor_key(chat, wakeup, member)?, cursor));
        }
    }
    Ok(cursors)
}

/// Keep the public request stable for idempotent registration and source
/// checks. Only the next poll sees the last confirmed intermediate state.
pub(crate) fn effective_condition(
    db: &Db<'_>,
    chat: &str,
    wakeup: &str,
    condition: &WaitCondition,
) -> Result<WaitCondition> {
    let mut effective = condition.clone();
    if followed(condition)
        && let WaitCondition::Plugin { input, .. } = &mut effective
    {
        if let Some(cursor) = db.kv(&cursor_key(chat, wakeup, condition)?)? {
            input.0.insert("baseline".into(), cursor);
        } else if input.0.get("baseline").is_some_and(Value::is_string) {
            input.0.remove("baseline");
        }
    }
    Ok(effective)
}

// A registration can wait for a slow sibling after its GitHub request
// finishes. Fence stale results independently of visible links, including
// suppressed inference and pushes which return no publishable snapshot.
fn read_key(run: &Value, repo: &str, request: &Value) -> String {
    let chat = text(run, "chatId");
    let repo = repo.to_ascii_lowercase();
    let number = if request["type"] == "github_pr_checks" {
        &request["prNumber"]
    } else {
        &request["number"]
    };
    format!("github-read:{chat}:{repo}:{number}")
}

fn record_read(db: &Db<'_>, run: &Value, repo: &str, request: &Value) -> Result<()> {
    let at = now();
    // Initial plugin reads and publication complete well within a day.
    db.set_as(&read_key(run, repo, request), &at, Some(at + 86_400_000))
}

pub(crate) fn newer_read(
    db: &Db<'_>,
    run: &Value,
    condition: &WaitCondition,
    started_at: i64,
) -> Result<bool> {
    if !followed(condition) && !checks_only(condition) {
        return Ok(false);
    }
    let request = waits::condition_wire(condition);
    let Ok(repo) = repository(db, run, &request) else {
        return Ok(false);
    };
    Ok(db
        .kv_as::<i64>(&read_key(run, &repo, &request))?
        .is_some_and(|at| at > started_at))
}

/// A checks-only grant cannot certify the full item. An observation can
/// withdraw stale evidence, then a separately authorized read rebuilds it.
fn reconcile_checks(
    db: &Db<'_>,
    run: &Value,
    condition: &WaitCondition,
    observed: Option<&conditions::Observed>,
) -> Result<()> {
    let request = waits::condition_wire(condition);
    let Ok(repo) = repository(db, run, &request) else {
        return Ok(());
    };
    if observed.is_some() {
        record_read(db, run, &repo, &request)?;
    }
    let prefix = format!("{LINKS}{}:", text(run, "chatId"));
    for (key, mut link) in db.keys_as::<Link>(&prefix)? {
        if !matches_item(&request, &link.item)
            || !repo.eq_ignore_ascii_case(&link.item.repository)
            || link.authorize(db, run).is_err()
        {
            continue;
        }
        let terminal = observed.and_then(|o| o.result.as_ref());
        let unchanged = observed.is_some()
            && link.item.status == "open"
            && link.item.head_sha.as_deref() == request["headSha"].as_str()
            && match terminal {
                Some(result) => {
                    result["state"] == "completed"
                        && result["conclusion"].as_str() == link.item.checks.as_deref()
                }
                None => link.item.checks.as_deref() == Some("pending"),
            };
        link.item.unavailable |= !unchanged;
        if !unchanged && request["projectId"] == link.item.project_id {
            link.pending.insert(String::new());
            link.save(db, &key, Some(now()))?;
        } else {
            link.save(db, &key, link.next)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Evidence<'a> {
    Snapshot(&'a Snapshot),
    Superseded(&'a Value),
    Partial(&'a Value),
    Rejected(&'a ReadHead),
}

/// A failed registration can still disprove the head of a previous wait.
/// Keep only the evidence needed to withdraw it. Never publish a positive
/// observation, create a link or arm a watch from a rejected request.
pub(crate) struct ReadHead {
    condition: WaitCondition,
    source: ObservationSource,
    started_at: i64,
    partial: Value,
    verified: Option<Value>,
}

impl ReadHead {
    pub(crate) fn capture(
        condition: &WaitCondition,
        observed: &conditions::Observed,
    ) -> Option<Self> {
        if !followed(condition) && !checks_only(condition) {
            return None;
        }
        let raw = observed
            .github_snapshot
            .as_ref()
            .or(observed.result.as_ref())?;
        let head = if raw["state"] == "superseded" {
            &raw["currentHeadSha"]
        } else {
            &raw["headSha"]
        };
        let number = raw.get("number").or_else(|| raw.get("prNumber"))?;
        let head = head.as_str().filter(|value| {
            value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        })?;
        Some(Self {
            condition: condition.clone(),
            source: observed.source.clone()?,
            started_at: observed.started_at,
            verified: (observed
                .result
                .as_ref()
                .is_none_or(|r| r["state"] != "unavailable")
                && raw["retry"] != true)
                .then(|| raw.clone()),
            partial: json!({
                "state": "unavailable",
                "kind": "pull",
                "number": number,
                "repository": raw["repository"],
                "headSha": head,
                "intermediateHeadSha": raw["intermediateHeadSha"],
            }),
        })
    }

    // Compare only the facts this read could verify. In particular a
    // pending checks probe has no opinion on reviews or mergeability.
    fn contradicts(&self, prior: &Value) -> bool {
        fn status(value: &Value) -> &str {
            value["status"]
                .as_str()
                .or_else(|| value["pullRequestState"].as_str())
                .unwrap_or("open")
        }

        fn conclusion(value: &Value) -> &str {
            value["checks"]
                .as_str()
                .or_else(|| value["conclusion"].as_str())
                .unwrap_or("pending")
        }

        fn details(value: &Value) -> Option<&Value> {
            value
                .get("checkDetails")
                .or_else(|| value.get("checks").filter(|checks| checks.is_array()))
        }

        let Some(current) = &self.verified else {
            return true;
        };
        if !status(prior).eq_ignore_ascii_case(status(current)) {
            return true;
        }
        if current["state"] == "superseded" {
            // Only the head and lifecycle were verified.
            return false;
        }
        let both_follow = prior["prNumber"].is_null() && current["prNumber"].is_null();
        if both_follow
            && (["review", "mergeable", "blocking"]
                .iter()
                .any(|key| prior[*key] != current[*key])
                || (prior["baseline"].is_object()
                    && prior["baseline"]["opinions"] != current["baseline"]["opinions"]))
        {
            return true;
        }
        if !status(current).eq_ignore_ascii_case("open") {
            return false;
        }
        if conclusion(prior) != conclusion(current) {
            return true;
        }
        match (details(prior), details(current)) {
            (Some(before), Some(after)) => {
                check_outcomes(before, prior.get("missingChecks"))
                    != check_outcomes(after, current.get("missingChecks"))
            }
            _ => false,
        }
    }

    pub(crate) fn withdraw(&self, db: &Db<'_>, run: &Value) -> Result<()> {
        let request = waits::condition_wire(&self.condition);
        if newer_read(db, run, &self.condition, self.started_at)?
            || self.source.authorize(db, run, &request).is_err()
        {
            return Ok(());
        }
        let Ok(repo) = repository(db, run, &request) else {
            return Ok(());
        };
        let Some(number) = self.partial["number"]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
        else {
            return Ok(());
        };
        let project = text(&request, "projectId");
        // Even a hidden link can have a pinned workspace wait. Use a
        // transient identity, never save it over a real subscription.
        let mut identity = new_link(db, run, project, "pull", number, repo, None)?;
        if !matches_item(&request, &identity.item)
            || !text(&self.partial, "repository").eq_ignore_ascii_case(&identity.item.repository)
        {
            return Ok(());
        }
        if followed(&self.condition) {
            identity.source = Some(self.source.clone());
        }
        refresh_aliases(db, run, &request, Evidence::Rejected(self))?;
        reconcile_refresh(
            db,
            run,
            &mut identity,
            Refresh::Rejected(self),
            self.started_at,
        )
    }
}

/// A contradictory observation invalidates a second project's old summary.
/// Fetch its replacement under that link's own project and account grants.
fn refresh_aliases(
    db: &Db<'_>,
    run: &Value,
    request: &Value,
    evidence: Evidence<'_>,
) -> Result<()> {
    let Ok(repo) = repository(db, run, request) else {
        return Ok(());
    };
    match evidence {
        Evidence::Snapshot(item) if !item.repository.eq_ignore_ascii_case(&repo) => return Ok(()),
        Evidence::Partial(raw)
            if !text(raw, "repository").eq_ignore_ascii_case(&repo)
                || if request["type"] == "github_pr_checks" {
                    raw["kind"] != "pull" || raw["number"] != request["prNumber"]
                } else {
                    raw["kind"] != request["kind"] || raw["number"] != request["number"]
                } =>
        {
            return Ok(());
        }
        _ => {}
    }
    record_read(db, run, &repo, request)?;
    let prefix = format!("{LINKS}{}:", text(run, "chatId"));
    for (key, mut other) in db.keys_as::<Link>(&prefix)? {
        let previous = &other.item;
        let original = request["projectId"] == previous.project_id;
        if (original && !matches!(evidence, Evidence::Partial(_) | Evidence::Rejected(_)))
            || !matches_item(request, previous)
            || !previous.repository.eq_ignore_ascii_case(&repo)
            || other.authorize(db, run).is_err()
        {
            continue;
        }
        let different_head = |head: &str| {
            previous
                .head_sha
                .as_ref()
                .is_none_or(|old| !head.eq_ignore_ascii_case(old))
        };
        let contradicted = match evidence {
            Evidence::Superseded(result) => {
                // A stale watch can discover a closure on the very head
                // already displayed by a different project.
                result["status"]
                    .as_str()
                    .is_some_and(|status| status != previous.status)
                    || result["currentHeadSha"]
                        .as_str()
                        .is_some_and(different_head)
                    || result["intermediateHeadSha"]
                        .as_str()
                        .is_some_and(different_head)
            }
            Evidence::Rejected(read) => {
                read.partial["headSha"].as_str().is_some_and(different_head)
                    || read.partial["intermediateHeadSha"]
                        .as_str()
                        .is_some_and(different_head)
                    || read.contradicts(&serde_json::to_value(previous)?)
            }
            Evidence::Partial(raw) => {
                original
                    || raw["headSha"].as_str().is_some_and(different_head)
                    || raw["intermediateHeadSha"]
                        .as_str()
                        .is_some_and(different_head)
            }
            Evidence::Snapshot(item) => {
                previous.head_sha != item.head_sha
                    || previous.status != item.status
                    || previous.checks != item.checks
                    || previous.review != item.review
                    || previous.mergeable != item.mergeable
                    || previous.blocking != item.blocking
            }
        };
        // Fence in-flight reads even when the visible summary agrees or
        // does not exist yet. A hidden origin stores no timestamp of its own.
        // Preserve the alias's original schedule and requesters.
        other.item.unavailable |= contradicted;
        other.save(db, &key, other.next)?;
    }
    Ok(())
}

/// Update the linked summary even if only an agent is watching. An agent's
/// selection must never advance a person's cursor or consume their alerts.
pub(crate) fn observe_wait(
    db: &Db<'_>,
    run: &Value,
    wakeup: &str,
    deadline: i64,
    condition: &WaitCondition,
    observed: Option<&conditions::Observed>,
) -> Result<()> {
    if checks_only(condition) {
        return reconcile_checks(db, run, condition, observed);
    }
    if !followed(condition) {
        return Ok(());
    }
    let request = waits::condition_wire(condition);
    let Ok(key) = request_key(db, run, &request) else {
        return Ok(());
    };
    let snapshot = observed.and_then(|observation| {
        let value = observation
            .github_snapshot
            .as_ref()
            .or(observation.result.as_ref())?;
        if value["state"] != "completed" && value["state"] != "closed" {
            return None;
        }
        let source = observation.source.as_ref()?;
        source.authorize(db, run, &request).ok()?;
        let snapshot: Snapshot = serde_json::from_value(value.clone()).ok()?;
        (snapshot.kind == request["kind"]
            && snapshot.number == request["number"]
            && snapshot.baseline.is_object())
        .then_some((snapshot, source))
    });
    // A hidden origin suppresses inference, never the withdrawal of
    // contradicted evidence on another independently authorized link.
    if let Some((snapshot, _)) = &snapshot {
        refresh_aliases(db, run, &request, Evidence::Snapshot(snapshot))?;
    } else if let Some(observation) = observed
        && let Some(result) = &observation.result
        && let Some(source) = &observation.source
        && source.authorize(db, run, &request).is_ok()
    {
        if result["state"] == "superseded" && result["currentHeadSha"].is_string() {
            refresh_aliases(db, run, &request, Evidence::Superseded(result))?;
        } else if result["state"] == "unavailable" && result["headSha"].is_string() {
            refresh_aliases(db, run, &request, Evidence::Partial(result))?;
        }
    }
    if let Some((snapshot, _)) = &snapshot
        && observed.is_some_and(|o| o.result.is_none())
    {
        db.set(
            &cursor_key(text(run, "chatId"), wakeup, condition)?,
            &snapshot.baseline,
            Some(deadline),
        )?;
    }
    let Some(mut link) = db.kv_as::<Link>(&key)? else {
        return Ok(());
    };
    if link.authorize(db, run).is_err() {
        return Ok(());
    }
    let caller_cursor = !wakeup.starts_with(WAKE) && request.get("baseline").is_some();
    if let Some((mut snapshot, source)) = snapshot
        && snapshot
            .repository
            .eq_ignore_ascii_case(&link.item.repository)
    {
        // Never feed an agent-provided baseline or its diffs to another reader.
        snapshot.baseline["watching"] = false.into();
        if !caller_cursor {
            link.pending.remove("");
        }
        snapshot.reconcile_cursor(&link.baseline);
        publish(&mut link, snapshot, source.clone());
        if link.wakeup.as_deref() == Some(wakeup)
            && let Some(result) = observed.and_then(|o| o.result.as_ref())
            && let Some(triggered) = result["triggered"].as_array()
        {
            link.ready_reports = confirmed_reports(
                &link.item,
                &link.baseline,
                triggered.iter().filter_map(Value::as_str),
            );
        }
    } else {
        link.item.unavailable = true;
    }
    if caller_cursor || link.item.unavailable {
        let requester = if link.wakeup.as_deref() == Some(wakeup) {
            link.waiting_member.clone().unwrap_or_default()
        } else {
            String::new()
        };
        link.pending.insert(requester);
    }
    let watching = link.reminders.values().any(|r| !r.events.is_empty());
    let next = (watching || !link.pending.is_empty()).then(now);
    link.save(db, &key, next)
}

/// One replacement per conversation, valid only for the matching wait id.
/// Never rewrite history or emit a second continuation event.
pub(super) fn staged_key(chat: &str) -> String {
    format!("github-staged:{chat}")
}

fn binding_key(chat: &str) -> String {
    format!("github-wait-source:{chat}")
}

/// A direct workspace wait can outlive its inferred link, or be registered
/// with inference suppressed. Bind its original authority independently.
pub(crate) fn bind_wait(db: &Db<'_>, run: &Value, wakeup: &ChatWakeup) -> Result<()> {
    if let Some(condition) = &wakeup.condition
        && waits::sources(condition).into_iter().any(followed)
    {
        let binding = (&wakeup.id, conditions::github_grant(db, run)?);
        db.set_as(&binding_key(text(run, "chatId")), &binding, None)?;
    }
    Ok(())
}

pub(crate) fn authorized_wait(db: &Db<'_>, chat: &Conversation, run: &Value) -> Result<bool> {
    let Some(wakeup) = &chat.wakeup else {
        return Ok(true);
    };
    authorized_input(db, run, wakeup)
}

/// Recheck the journaled wait even after chat_tick has consumed the live
/// wakeup. A member can lose access during preparation or admission.
pub(crate) fn authorized_input(db: &Db<'_>, run: &Value, wakeup: &ChatWakeup) -> Result<bool> {
    let chat_id = text(run, "chatId");
    let Some(condition) = &wakeup.condition else {
        return Ok(true);
    };
    if !waits::github_results_authorized(db, run, wakeup) {
        return Ok(false);
    }
    if !wakeup.id.starts_with(WAKE) {
        // A settled any-group keeps null for the losing slots. Revoking
        // access to an unused source cannot cancel another member's result.
        let settled = wakeup
            .progress
            .observation
            .as_ref()
            .and_then(|observation| observation.members.as_ref())
            .filter(|_| matches!(condition, WaitCondition::Group { mode, .. } if mode == "any"));
        let mut sources = waits::sources(condition)
            .into_iter()
            .enumerate()
            .filter(|(index, member)| {
                followed(member)
                    && settled
                        .and_then(|members| members.get(*index))
                        .is_none_or(|member| member.result.is_some())
            })
            .map(|(_, member)| member)
            .peekable();
        if sources.peek().is_none() {
            return Ok(true);
        }
        let Some((id, grant)) = db.kv_as::<(String, String)>(&binding_key(chat_id))? else {
            return Ok(false);
        };
        return Ok(id == wakeup.id
            && grant == conditions::github_grant(db, run)?
            && sources
                .all(|member| waits::access(db, run, &waits::condition_wire(member)).is_ok()));
    }
    let request = waits::condition_wire(condition);
    let Ok(key) = request_key(db, run, &request) else {
        return Ok(false);
    };
    Ok(db.kv_as::<Link>(&key)?.is_some_and(|link| {
        link.wakeup.as_ref() == Some(&wakeup.id)
            && link.waiting_member.as_ref().is_none_or(|account| {
                crate::agent_access::authorize_member_chat_in(db, account, chat_id).is_ok()
            })
            && link.authorize(db, run).is_ok()
    }))
}

/// A queued continuation still belongs to the requesting member. Reconcile
/// their current Beacon membership before each deferred dispatch.
pub(crate) async fn verify_wait_member(s: &Service, chat: &str, wakeup: &str) -> Result<()> {
    if !wakeup.starts_with(WAKE) {
        return Ok(());
    }
    let started = std::time::Instant::now();
    let prefix = format!("{LINKS}{chat}:");
    let id = wakeup.to_owned();
    let member = s
        .store
        .read(move |db| {
            Ok(db.keys_as::<Link>(&prefix)?.into_iter().any(|(_, link)| {
                link.wakeup.as_ref() == Some(&id) && link.waiting_member.is_some()
            }))
        })
        .await?;
    if member {
        s.memberships.verify_membership_since(s, started).await?;
    }
    Ok(())
}

/// A project can change origin between turns. Keep both records so that
/// removing a stale one cannot change the replacement's reminders or wait.
fn update_key(db: &Db<'_>, chat: &str, input: &UpdateGithubLinksInput) -> Result<String> {
    let project = &input.project_id;
    let kind = &input.kind;
    let number = input.number;
    if let Some(repo) = &input.repository {
        if input.action == "link" {
            let run = required(db.run(chat)?, "Start the conversation first.")?;
            let current = repository(db, &run, &condition(project, kind, number))?;
            if !current.eq_ignore_ascii_case(repo) {
                return Err(Error::conflict(
                    "The GitHub repository changed. Refresh the project list.",
                ));
            }
        }
        return Ok(key(chat, project, kind, number, repo));
    }

    // Short requests are safe only if the project and number identify
    // one repository across both visible links and dismissed suggestions.
    let prefix = key(chat, project, kind, number, "");
    let hidden = format!("{HIDDEN}{prefix}");
    let mut repos = BTreeSet::new();
    if let Some(project) = db.project(project)?
        && let Some(repo) = conditions::github_repository(&project.origin)
    {
        repos.insert(repo);
    }
    for prefix in [&prefix, &hidden] {
        for (stored, _) in db.keys(prefix)? {
            if let Some(repo) = stored.strip_prefix(prefix) {
                repos.insert(repo.to_owned());
            }
        }
    }
    if repos.len() > 1 {
        return Err(Error::conflict(
            "Specify the repository from list_github_links.",
        ));
    }
    Ok(format!("{prefix}{}", repos.pop_first().unwrap_or_default()))
}

pub(crate) fn update(
    db: &Db<'_>,
    input: &UpdateGithubLinksInput,
    reader: Option<&str>,
    member: Option<&str>,
    origin: &Origin,
) -> Result<GithubLinks> {
    let chat_id = input.chat_id.to_string();
    let mut chat = conversation(db, &chat_id)?;
    require_live(&chat)?;
    crate::validation::uuid(&input.project_id)?;
    if input.number < 1 || !matches!(input.kind.as_str(), "pull" | "issue") {
        return Err(Error::bad(
            "Choose a GitHub pull request or issue by number.",
        ));
    }
    let key = update_key(db, &chat_id, input)?;
    let account = || {
        reader
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Error::forbidden("Personal reminders require a Cairn account."))
    };
    match input.action.as_str() {
        "unlink" => {
            if let Some(link) = db.kv_as::<Link>(&key)? {
                link.unschedule(db, &key)?;
                if chat
                    .wakeup
                    .as_ref()
                    .is_some_and(|w| Some(&w.id) == link.wakeup.as_ref())
                {
                    chat.wakeup = None;
                    db.save_conversation(&chat)?;
                }
                db.delete(&key)?;
                db.set(&format!("{HIDDEN}{key}"), &Value::Bool(true), None)?;
            }
        }
        "link" => {
            let run = required(db.run(&chat_id)?, "Start the conversation first.")?;
            create(
                db,
                &run,
                &input.project_id,
                &input.kind,
                input.number,
                false,
                member,
            )?;
        }
        action => {
            let mut link = required(db.kv_as::<Link>(&key)?, "GitHub link not found.")?;
            let mut next = link.next;
            let mut changed = true;
            if action == "ack" {
                if let Some(person) = link.reminders.get_mut(account()?) {
                    person.alerts.clear();
                    if person.events.is_empty() {
                        link.reminders.remove(account()?);
                    }
                }
            } else if action == "remind" && input.events.as_ref().is_some_and(Vec::is_empty) {
                link.reminders.remove(account()?);
                if link.pending.is_empty() && link.reminders.values().all(|r| r.events.is_empty()) {
                    next = None;
                }
            } else {
                let run = required(db.run(&chat_id)?, "Start the conversation first.")?;
                link.authorize(db, &run)?;
                match action {
                    "refresh" => {
                        // Retrying the same command must not fence an active read.
                        let requester = member.unwrap_or_default().to_owned();
                        changed = link.pending.insert(requester) || !link.refreshing;
                        link.refreshing = true;
                        next = Some(now());
                    }
                    "wait" => {
                        schedule(db, &mut link, input, &run, origin)?;
                        link.waiting_member = member.map(str::to_owned);
                    }
                    "remind" => {
                        let events = selection(input)?;
                        if link.item.unavailable || !link.baseline.is_object() {
                            return Err(Error::conflict("Wait for a current GitHub observation."));
                        }
                        // A stale editor must not replace a terminal alert
                        // with a subscription that cannot run.
                        if link.item.kind == "pull" && link.item.status != "open" {
                            return Err(Error::conflict("This pull request is no longer open."));
                        }
                        let person = link.reminders.entry(account()?.to_owned()).or_default();
                        let initial = initial_events(&link.item);
                        person.alerts.retain(|name| events.contains(name));
                        person.unconfirmed.retain(|name| events.contains(name));
                        for name in &events {
                            if person.events.contains(name) {
                                continue;
                            }
                            if initial.contains(&name.as_str()) && !person.alerts.contains(name) {
                                person.alerts.push(name.clone());
                            }
                            // The review requirement may already be visible
                            // while check actions are still unconfirmed.
                            if unconfirmed(&link.item, name) {
                                person.unconfirmed.insert(name.clone());
                            }
                        }
                        person.member = member.is_some();
                        person.events = events;
                        next = Some(now());
                    }
                    _ => return Err(Error::bad("Unknown GitHub link action.")),
                }
            }
            if changed {
                link.save(db, &key, next)?;
            }
        }
    }
    list(
        db,
        &ListGithubLinksInput {
            chat_id: Some(input.chat_id.clone()),
            repository: None,
            number: None,
            alerts_only: None,
        },
        reader,
        member,
    )
}

/// Every request in the plugin, including paginated reads, checks the same
/// link generation. A late response cannot restore a removed or replaced link.
#[derive(Clone)]
pub(crate) struct Probe {
    member_only: bool,
    key: String,
    revision: String,
}

impl Probe {
    pub(crate) fn authorize(&self, db: &Db<'_>, run: &Value) -> Result<()> {
        let link = required(db.kv_as::<Link>(&self.key)?, "GitHub link removed.")?;
        if link.revision != self.revision {
            return Err(Error::conflict("GitHub link changed."));
        }
        require_live(&conversation(db, &link.item.chat_id)?)?;
        for account in link.pending.iter().filter(|a| !a.is_empty()) {
            crate::agent_access::authorize_member_chat_in(db, account, &link.item.chat_id)?;
        }
        for (account, person) in &link.reminders {
            if person.member && !person.events.is_empty() {
                crate::agent_access::authorize_member_chat_in(db, account, &link.item.chat_id)?;
            }
        }
        link.authorize(db, run)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    repository: String,
    number: i32,
    kind: String,
    status: String,
    head_sha: Option<String>,
    mergeable: Option<String>,
    review: Option<String>,
    checks: Option<String>,
    blocking: Vec<String>,
    baseline: Value,
    observed_comments: Option<Value>,
    observed_review_comments: Option<Value>,
}

impl Snapshot {
    /// A workspace baseline may contain arbitrary cursors. Use GitHub's raw
    /// timestamps and retain only our own high water marks across deletions.
    fn reconcile_cursor(&mut self, previous: &Value) {
        for (field, current) in [
            ("comments", self.observed_comments.take()),
            ("reviewComments", self.observed_review_comments.take()),
        ] {
            let mut current = current.unwrap_or_else(|| self.baseline[field].clone());
            if !current.is_object() {
                continue;
            }
            let prior = &previous[field];
            let before = text(prior, "at");
            let after = text(&current, "at");
            if before > after {
                current = prior.clone();
            } else if before == after
                && let Some(ids) = current["ids"].as_array_mut()
            {
                for id in prior["ids"].as_array().into_iter().flatten() {
                    if !ids.contains(id) {
                        ids.push(id.clone());
                    }
                }
            }
            self.baseline[field] = current;
        }
        let same_head = self.head_sha.as_deref() == previous["headSha"].as_str();
        let inherited = |field: &str| {
            if same_head {
                previous[field].clone()
            } else {
                Value::Null
            }
        };
        if self.checks.as_deref() == Some("unknown") {
            self.baseline["checks"] = inherited("checks");
            self.baseline["failures"] = inherited("failures");
        }
        if self.mergeable.as_deref() == Some("unknown")
            && !self.blocking.iter().any(|b| b == "behind")
        {
            self.baseline["mergeable"] = inherited("mergeable");
        }
        let fields = self
            .baseline
            .as_object_mut()
            .expect("checked GitHub baseline");
        fields.remove("startFailures");
        fields.remove("startApproval");
        fields.remove("reportedActions");
    }
}

fn blocker_ids(baseline: &Value, event: &str) -> BTreeSet<String> {
    let ids = |field: &str| {
        baseline[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
    };
    match event {
        "conflicts" => baseline["mergeable"]
            .as_str()
            .filter(|v| matches!(*v, "conflicting" | "behind"))
            .map(str::to_owned)
            .into_iter()
            .collect(),
        "reviews" => ids("opinions")
            .filter(|id| id.ends_with(":CHANGES_REQUESTED"))
            .collect(),
        "failures" => ids("failures").collect(),
        "approval_required" => ids("failures")
            .filter(|id| id.ends_with(":ACTION_REQUIRED"))
            .chain((baseline["review"] == "review_required").then(|| "review_required".to_owned()))
            .collect(),
        _ => BTreeSet::new(),
    }
}

fn publish(link: &mut Link, snapshot: Snapshot, source: ObservationSource) {
    let item = &mut link.item;
    let new_head = item.head_sha != snapshot.head_sha;
    item.status = snapshot.status;
    item.head_sha = snapshot.head_sha;
    item.mergeable = snapshot.mergeable;
    item.review = snapshot.review;
    item.checks = snapshot.checks;
    item.blocking = snapshot.blocking;
    link.refreshing = false;
    item.observed_at = Some(now());
    item.unavailable = false;
    let previous = std::mem::replace(&mut link.baseline, snapshot.baseline);
    for reports in [&mut link.reported, &mut link.ready_reports] {
        reports.retain(|event, delivered| {
            // Partial recovery removes resolved identities, not the remaining
            // failures. A later recurrence can be delivered again.
            let current = blocker_ids(&link.baseline, event);
            delivered.retain(|id| current.contains(id));
            !new_head && !delivered.is_empty()
        });
    }
    link.source = Some(source);
    prune_alerts(link, new_head);
    let item = &link.item;
    let initial = initial_events(item);
    for person in link.reminders.values_mut() {
        for event in &person.events {
            let recovered = !unconfirmed(item, event) && person.unconfirmed.remove(event);
            let activate = recovered
                && if event == "approval_required" {
                    // Acknowledging a review does not acknowledge a check
                    // action that was unreadable at subscription time.
                    item.blocking.iter().any(|b| b == "approval_required")
                } else {
                    initial.contains(&event.as_str())
                };
            let changed = reminder_changed(&previous, &link.baseline, item, event);
            if (activate || changed) && !person.alerts.contains(event) {
                person.alerts.push(event.clone());
            }
        }
        if item.kind == "pull" && item.status != "open" {
            person.events.clear();
            person.unconfirmed.clear();
        }
    }
}

fn prune_alerts(link: &mut Link, new_head: bool) {
    let item = &link.item;
    for person in link.reminders.values_mut() {
        // The inbox presents alerts alongside the current head. Never attach a
        // favorable result to another commit or retain it after a failed rerun.
        person.alerts.retain(|name| match name.as_str() {
            "comments" | "closed" | "reopened" | "merged" => true,
            // An unreadable check hides the alert until the same head is
            // confirmed again. It must not acknowledge it for the reader.
            "success" => {
                !new_head
                    && item.status == "open"
                    && matches!(item.checks.as_deref(), Some("success" | "unknown"))
            }
            _ => !new_head,
        });
    }
}

/// Keep the accepted job/task outcomes and null losing slots frozen. Only
/// the GitHub evidence can be withdrawn by a later read during retirement.
pub(crate) fn revise_frozen(wakeup: &ChatWakeup, frozen: &mut cairn_contracts::WaitObservation) {
    let Some(condition) = &wakeup.condition else {
        return;
    };
    for (index, member) in waits::sources(condition).into_iter().enumerate() {
        if !followed(member) && !checks_only(member) {
            continue;
        }
        let (current, accepted) = if let Some(slots) = &wakeup.members {
            let Some(accepted) = frozen
                .members
                .as_mut()
                .and_then(|members| members.get_mut(index))
                .and_then(|entry| entry.result.as_deref_mut())
            else {
                continue;
            };
            (
                slots.get(index).and_then(|slot| slot.observation.as_ref()),
                accepted,
            )
        } else {
            (wakeup.progress.observation.as_ref(), &mut *frozen)
        };
        if let Some(current) = current
            && (matches!(current.state.as_str(), "superseded" | "unavailable")
                || current
                    .plugin_result
                    .as_ref()
                    .is_some_and(|result| result.0.contains_key("previouslyTriggered")))
        {
            *accepted = current.clone();
        }
    }
}

/// A ready observation can still be cancelled, replaced or lose its member
/// before dispatch. Suppression starts only after the matching turn succeeds.
pub(crate) fn complete_delivery(db: &Db<'_>, run: &Value) -> Result<()> {
    let Some(wakeup) = run["waitInputId"]
        .as_str()
        .filter(|id| id.starts_with(WAKE))
    else {
        return Ok(());
    };
    if waits::execution_id(run) != wakeup {
        return Ok(());
    }
    let chat = text(run, "chatId");
    for (key, mut link) in db.keys_as::<Link>(&format!("{LINKS}{chat}:"))? {
        if link.wakeup.as_deref() != Some(wakeup) || link.ready_reports.is_empty() {
            continue;
        }
        // A refresh after the launch claim may replace the staged input
        // for a retry. The successful turn consumed the earlier report.
        // The same selection can include both an observed review
        // requirement and earlier check actions retained across an outage.
        // publish has already pruned any confirmed recoveries.
        for (event, ids) in std::mem::take(&mut link.ready_reports) {
            link.reported.entry(event).or_default().extend(ids);
        }
        db.set_as(&key, &link, None)?;
        break;
    }
    Ok(())
}

/// Cursors retain identities through unknown reads, but a delivery may
/// suppress only the blockers actually confirmed in this observation.
fn confirmed_reports<'a>(
    item: &GithubLink,
    baseline: &Value,
    triggered: impl Iterator<Item = &'a str>,
) -> BTreeMap<String, BTreeSet<String>> {
    let confirmed = initial_events(item);
    let mut reports = BTreeMap::new();
    for event in triggered.filter(|event| confirmed.contains(event)) {
        let mut ids = blocker_ids(baseline, event);
        if event == "approval_required" && item.checks.as_deref() == Some("unknown") {
            ids.retain(|id| id == "review_required");
        }
        if !ids.is_empty() {
            reports.insert(event.to_owned(), ids);
        }
    }
    reports
}

fn stage_delivery(
    db: &Db<'_>,
    link: &mut Link,
    wakeup: &str,
    request: &Value,
    baseline: &Value,
    triggered: &[&str],
) -> Result<()> {
    if wakeup.starts_with(WAKE) {
        let reports = confirmed_reports(&link.item, baseline, triggered.iter().copied());
        if link.wakeup.as_deref() == Some(wakeup) {
            link.ready_reports = reports;
        } else {
            // The read and the mission may belong to separate projects
            // pointing at the same PR. Only the scheduled link owns rearm.
            let key = key(
                &link.item.chat_id,
                text(request, "projectId"),
                &link.item.kind,
                link.item.number,
                &link.item.repository,
            );
            if let Some(mut target) = db.kv_as::<Link>(&key)?
                && target.wakeup.as_deref() == Some(wakeup)
            {
                target.ready_reports = reports;
                // Even with the same visible summary, the other project's
                // comment, opinion or queue cursor can predate this delivery.
                // Re-arm only after that project has confirmed a fresh cursor.
                target.item.unavailable = true;
                target
                    .pending
                    .insert(target.waiting_member.clone().unwrap_or_default());
                target.save(db, &key, Some(now()))?;
            }
        }
    }
    Ok(())
}

fn shared_display(item: &GithubLink, events: &[&str]) -> Value {
    let kind = if item.kind == "pull" { "PR" } else { "Issue" };
    let title = format!("{kind} #{} · {}", item.number, item.status);
    let tone = if events.contains(&"failures") {
        "error"
    } else if item.blocking.is_empty() {
        "neutral"
    } else {
        "warning"
    };
    json!({
        "title": title,
        "detail": events.join(", "),
        "tone": tone,
    })
}

/// Consume a shared observation against the mission's own cursor. A selected
/// transition might already be over by the time the next agent poll runs.
fn shared_result(
    db: &Db<'_>,
    link: &mut Link,
    wakeup: &str,
    deadline: i64,
    member: &WaitCondition,
    snapshot: &Value,
) -> Result<Option<Value>> {
    let request = waits::condition_wire(&effective_condition(
        db,
        &link.item.chat_id,
        wakeup,
        member,
    )?);
    let Some(events) = request["events"].as_array() else {
        return Ok(None);
    };
    let previous = &request["baseline"];
    // An unchecked group member must still pass the plugin's input checks.
    if !previous.is_object()
        || (events.iter().any(|e| e == "comments")
            && (!previous["comments"].is_object()
                || (link.item.kind == "pull" && !previous["reviewComments"].is_object())))
    {
        return Ok(None);
    }
    // The link may be another project with no prior history. Reconcile
    // raw observations against the mission, including comment deletions
    // and unknown check or conflict states on the same head.
    let mut observation: Snapshot = serde_json::from_value(snapshot.clone())?;
    observation.reconcile_cursor(previous);
    let mut baseline = observation.baseline;
    if link.item.checks.as_deref() == Some("unknown") && previous["reportedActions"].is_array() {
        baseline["reportedActions"] = previous["reportedActions"].clone();
    }
    let mut activated = Vec::new();
    let mut triggered = Vec::new();
    let initial = initial_events(&link.item);
    for event in events.iter().filter_map(Value::as_str) {
        let starting = !previous["watching"]
            .as_array()
            .is_some_and(|list| list.iter().any(|e| e == event));
        // A missing checks result can defer action-required activation,
        // independently of an already delivered human review requirement.
        let activate = match event {
            "failures" | "approval_required" => {
                let failures = event == "failures";
                let flag = if failures {
                    "startFailures"
                } else {
                    "startApproval"
                };
                let start_check = starting || previous[flag] == true;
                if start_check && unconfirmed(&link.item, event) {
                    baseline[flag] = true.into();
                }
                if failures {
                    start_check && initial.contains(&event)
                } else {
                    link.item.blocking.iter().any(|name| {
                        (name == "review_required" && starting)
                            || (name == "approval_required" && start_check)
                    })
                }
            }
            _ => starting && initial.contains(&event),
        };
        if activate || reminder_changed(previous, &baseline, &link.item, event) {
            triggered.push(event);
        }
        if event != "conflicts" || !starting || !unconfirmed(&link.item, event) {
            activated.push(event);
        }
    }
    baseline["watching"] = json!(activated);
    let terminal = link.item.kind == "pull" && link.item.status != "open";
    if triggered.is_empty() && !terminal {
        db.set(
            &cursor_key(&link.item.chat_id, wakeup, member)?,
            &baseline,
            Some(deadline),
        )?;
        return Ok(None);
    }
    stage_delivery(db, link, wakeup, &request, &baseline, &triggered)?;
    let mut result = snapshot.clone();
    result["state"] = if terminal { "closed" } else { "completed" }.into();
    result["triggered"] = json!(triggered);
    result["baseline"] = baseline;
    // The snapshot's display describes changes from the link cursor.
    result["display"] = shared_display(&link.item, &triggered);
    Ok(Some(result))
}

// The checks condition lists unposted requirements separately. Follow
// mixes them with other pending results. Compare the same facts, preserving
// multiplicity even for two apps with the same check name.
fn check_outcomes<'a>(
    details: &'a Value,
    missing: Option<&'a Value>,
) -> Vec<(&'a str, &'a str, &'a str)> {
    let mut outcomes = details
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            (
                text(entry, "name"),
                text(entry, "type"),
                text(entry, "state"),
            )
        })
        .collect::<Vec<_>>();
    if let Some(names) = missing.and_then(Value::as_array) {
        outcomes.extend(
            names
                .iter()
                .filter_map(Value::as_str)
                .map(|name| (name, "missing", "pending")),
        );
    }
    outcomes.sort_unstable();
    outcomes
}

#[derive(Clone, Copy)]
enum Refresh<'a> {
    Shared(Option<&'a Value>),
    Rejected(&'a ReadHead),
}

/// A separate read may confirm a push while an older poll is in flight,
/// or while its completed result is waiting for execution capacity. Persist
/// supersession in the same transaction so neither can launch on old data.
fn reconcile_refresh(
    db: &Db<'_>,
    run: &Value,
    link: &mut Link,
    refresh: Refresh<'_>,
    started_at: i64,
) -> Result<()> {
    let current = match refresh {
        Refresh::Shared(raw) => raw,
        Refresh::Rejected(read) => Some(&read.partial),
    };
    // A partial response can prove a change of head, but cannot confirm
    // comments, blockers or any other state. Never substitute a cached SHA.
    let head = current
        .and_then(|value| value["headSha"].as_str())
        .unwrap_or_default();
    let intermediate = current.and_then(|value| value["intermediateHeadSha"].as_str());
    let current = current.filter(|value| value["state"] != "unavailable");
    // Callers authorize the read on the latest run using the observing
    // condition. A checks-only grant may withdraw evidence without follow.
    let mut owner = waits::Owner::for_run(db, run)?;
    let active = owner.resumable(run);
    let staged = owner.wakeup.is_none();
    if staged {
        if !cairn_contracts::RunStatus::of(run).is_some_and(cairn_contracts::RunStatus::is_active) {
            return Ok(());
        }
        let Some(input) = super::continuation::wait_input(db, run)? else {
            return Ok(());
        };
        owner.wakeup = Some(serde_json::from_value(input)?);
    }
    let Some(wakeup) = &mut owner.wakeup else {
        return Ok(());
    };
    if !authorized_input(db, run, wakeup)? {
        return Ok(());
    }
    let Some(condition) = &wakeup.condition else {
        return Ok(());
    };
    let mut changed = false;
    for (index, member) in waits::sources(condition).into_iter().enumerate() {
        if !followed(member) && !checks_only(member) {
            continue;
        }
        let request = waits::condition_wire(member);
        if !matches_item(&request, &link.item)
            || !repository(db, run, &request)
                .is_ok_and(|repo| repo.eq_ignore_ascii_case(&link.item.repository))
        {
            continue;
        }
        if wakeup
            .progress
            .observation
            .as_ref()
            .and_then(|o| o.members.as_ref())
            .is_some_and(|members| members.get(index).is_none_or(|m| m.result.is_none()))
        {
            // A settled any-group preserves null for every losing member.
            continue;
        }
        let slot = match &mut wakeup.members {
            Some(members) => &mut members[index],
            None => &mut wakeup.progress,
        };
        // An immediate snapshot can sit in an all-group until another
        // member settles. Its observed head is as binding as a watch pin.
        let recorded_head = slot
            .observation
            .as_ref()
            .and_then(|o| o.plugin_result.as_ref())
            .and_then(|result| result.0.get("headSha"))
            .and_then(Value::as_str);
        let expected = request["headSha"]
            .as_str()
            .or(recorded_head)
            .unwrap_or_default();
        // The link shows the latest commit. A mission must also account
        // for an intervening push that was reverted during this same read.
        let head = intermediate
            .filter(|other| {
                expected.eq_ignore_ascii_case(head) && !expected.eq_ignore_ascii_case(other)
            })
            .unwrap_or(head);
        let same_head = expected.eq_ignore_ascii_case(head);
        let pending = slot.observation.is_none();
        if slot
            .observation
            .as_ref()
            .is_some_and(|o| matches!(o.state.as_str(), "superseded" | "timed_out"))
            || (pending && (now() >= wakeup.wake_at || staged || started_at < wakeup.created_at))
            || (link.item.kind == "issue" && !pending)
            || (link.item.kind == "pull" && expected.is_empty())
        {
            continue;
        }
        let mut result = json!({
            "pluginId": "github",
            "type": "github_follow",
            "state": "superseded",
            "repository": link.item.repository,
            "kind": "pull",
            "number": link.item.number,
            "status": current.map_or("unknown", |_| link.item.status.as_str()),
            "headSha": expected,
            "currentHeadSha": head,
            "triggered": [],
        });
        if let Some(snapshot) = current
            && pending
            && same_head
            && followed(member)
        {
            if !active {
                continue;
            }
            let Some(observation) =
                shared_result(db, link, &wakeup.id, wakeup.wake_at, member, snapshot)?
            else {
                continue;
            };
            result = observation;
        } else if current.is_none() && (head.is_empty() || same_head) {
            if !slot
                .observation
                .as_ref()
                .is_some_and(|o| matches!(o.state.as_str(), "completed" | "closed"))
            {
                continue;
            }
            if let Refresh::Rejected(read) = refresh
                && let Some(prior) = slot
                    .observation
                    .as_ref()
                    .and_then(|o| o.plugin_result.as_ref())
                && !read.contradicts(&serde_json::to_value(prior)?)
            {
                continue;
            }
            // The mission cursor has advanced, so a comment or queue exit
            // cannot be rediscovered by polling. Keep category names as
            // history only. No prior evidence authorizes action now.
            if let Some(prior) = slot
                .observation
                .as_ref()
                .and_then(|o| o.plugin_result.as_ref())
                && let Some(events) = prior
                    .0
                    .get("previouslyTriggered")
                    .or_else(|| prior.0.get("triggered"))
            {
                result["previouslyTriggered"] = events.clone();
            }
            result["state"] = "unavailable".into();
            result["message"] = "GitHub could no longer confirm this observation. Verify the current state before acting.".into();
            result.as_object_mut().unwrap().remove("currentHeadSha");
        } else if let Some(latest) = current
            && same_head
        {
            let snapshot = &link.item;
            let Some(prior) = slot
                .observation
                .as_ref()
                .and_then(|o| o.plugin_result.as_ref())
            else {
                continue;
            };
            let contradicted = |field: &str, value: &str, latest: Option<&str>| {
                prior.0.get(field).and_then(Value::as_str) == Some(value) && latest != Some(value)
            };
            let new_blocker = prior
                .0
                .get("blocking")
                .and_then(Value::as_array)
                .is_some_and(|known| {
                    snapshot.blocking.iter().any(|blocker| {
                        !known
                            .iter()
                            .any(|value| value.as_str() == Some(blocker.as_str()))
                    })
                });
            // The required set can change without a push. Both the check
            // observer and a full snapshot can report an empty set.
            let outdated_checks = ["success", "no_required_checks"].iter().any(|value| {
                contradicted("checks", value, snapshot.checks.as_deref())
                    || contradicted("conclusion", value, snapshot.checks.as_deref())
            });
            // The aggregate can stay red while a second named check
            // fails. Keep a recovered failure as a historical event, but
            // never present a contradicted individual pass or approval.
            let prior_details = if checks_only(member) {
                "checks"
            } else {
                "checkDetails"
            };
            let details_changed = prior.0.get(prior_details).is_some_and(|details| {
                check_outcomes(details, prior.0.get("missingChecks"))
                    != check_outcomes(&latest["checkDetails"], None)
                    && (matches!(
                        snapshot.checks.as_deref(),
                        Some("failure" | "cancelled" | "pending")
                    ) || details.as_array().is_some_and(|checks| {
                        checks.iter().any(|check| {
                            check["state"] == "success"
                                && !latest["checkDetails"]
                                    .as_array()
                                    .is_some_and(|items| items.contains(check))
                        })
                    }))
            });
            let opinion_changed = prior
                .0
                .get("baseline")
                .is_some_and(|baseline| baseline["opinions"] != latest["baseline"]["opinions"]);
            // Keep the original reason for waking, but restore current
            // evidence only from a new same-head read. A partial response
            // still cannot attest to the result of a required check.
            let recovered = slot
                .observation
                .as_ref()
                .is_some_and(|o| o.state == "unavailable")
                && prior
                    .0
                    .get("previouslyTriggered")
                    .and_then(Value::as_array)
                    .is_some_and(|events| {
                        let awaiting_checks = events.iter().any(|event| {
                            matches!(
                                event.as_str(),
                                Some("failures" | "success" | "approval_required")
                            )
                        });
                        !awaiting_checks
                            || latest["checks"] != "unknown"
                            || snapshot.status != "open"
                    });
            // A replacement review or rerun can leave the summary unchanged.
            // If already queued, coalesce its confirmed identity into this
            // delivery so rearming does not deliver the same blocker again.
            let previous_events = prior
                .0
                .get("previouslyTriggered")
                .or_else(|| prior.0.get("triggered"))
                .unwrap_or(&Value::Null);
            let confirmed = initial_events(snapshot);
            // The refreshed observation will deliver every current blocker.
            // Remember only those selected by the mission, including a new
            // category that appeared after the first result was queued.
            let triggered = request["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|event| confirmed.contains(event))
                .collect::<Vec<_>>();
            let replacement = latest["triggered"].as_array().is_some_and(|events| {
                triggered
                    .iter()
                    .any(|event| events.iter().any(|e| e == *event))
            });
            let invalidated = replacement
                || new_blocker
                || details_changed
                || opinion_changed
                || outdated_checks
                || contradicted("review", "approved", snapshot.review.as_deref())
                || (checks_only(member)
                    && !prior
                        .0
                        .get("pullRequestState")
                        .and_then(Value::as_str)
                        .unwrap_or("OPEN")
                        .eq_ignore_ascii_case(&snapshot.status))
                || contradicted("mergeable", "mergeable", snapshot.mergeable.as_deref())
                || ["open", "closed", "merged"]
                    .iter()
                    .any(|status| contradicted("status", status, Some(&snapshot.status)));
            if !invalidated && !recovered {
                continue;
            }
            // Only a watch has terminal semantics. A one-shot snapshot
            // inside an all-group still completes on a closed PR.
            let terminal = snapshot.status != "open"
                && request["events"]
                    .as_array()
                    .is_some_and(|events| !events.is_empty());
            result["state"] = if terminal { "closed" } else { "completed" }.into();
            result["message"] = if recovered {
                "GitHub responded again after an outage. The original triggers are historical. Verify the current state before acting."
            } else {
                "A later GitHub read invalidated the earlier result. Verify the current state before acting."
            }.into();
            result["previouslyTriggered"] = previous_events.clone();
            result["review"] = json!(snapshot.review);
            result["checks"] = json!(snapshot.checks);
            result["mergeable"] = json!(snapshot.mergeable);
            result["blocking"] = json!(snapshot.blocking);
            // Keep the latest named outcomes when another blocker appears
            // before dispatch. Never carry forward stale details.
            for field in ["checkDetails", "checksTruncated"] {
                if let Some(value) = latest.get(field) {
                    result[field] = value.clone();
                }
            }
            result["display"] = json!({
                "tone": "warning",
                "title": format!("PR #{} changed before resumption", snapshot.number),
                "detail": snapshot.blocking.join(", "),
            });
            // After launch, a refresh can update the link but cannot add
            // another blocker to the prompt that the agent already received.
            if !staged || !RunCheckpoint::wait_launch_claimed_in(db, run)? {
                stage_delivery(
                    db,
                    link,
                    &wakeup.id,
                    &request,
                    &latest["baseline"],
                    &triggered,
                )?;
            }
        }
        if matches!(result["state"].as_str(), Some("superseded" | "unavailable"))
            && (!staged || !RunCheckpoint::wait_launch_claimed_in(db, run)?)
        {
            stage_delivery(db, link, &wakeup.id, &request, &Value::Null, &[])?;
        }
        if result["state"] == "superseded" {
            result["display"] = json!({
                "tone": "warning",
                "title": format!("PR #{} has a new head", link.item.number),
                "detail": head.chars().take(7).collect::<String>(),
            });
        }
        let observation = if let Some(source) = &link.source
            && followed(member)
        {
            let observation = waits::observed_from_wire(&result)?;
            let source = if request["projectId"] == link.item.project_id {
                source.clone()
            } else {
                source.related_github_read(db, run, &request, &link.item.project_id)?
            };
            let observed = conditions::Observed {
                started_at: now(),
                result: Some(result),
                display: None,
                source: Some(source),
                check_after: None,
                github_snapshot: None,
            };
            waits::record_observation_source(db, run, &wakeup.id, member, &observed)?;
            observation
        } else {
            // A failed first read can withdraw a result even if the linked
            // item was removed and added back. Publish no plugin data without
            // a source or under a different condition's grant.
            let superseded = result["state"] == "superseded";
            cairn_contracts::WaitObservation {
                state: if superseded { "superseded" } else { "unavailable" }.into(),
                display: superseded.then(|| cairn_contracts::WaitResultDisplay {
                    tone: "warning".into(),
                    title: "PR head changed".into(),
                    detail: "Check the latest commit before continuing.".into(),
                }),
                message: Some("A later GitHub read invalidated the earlier result. Verify the current head and status before acting.".into()),
                ..Default::default()
            }
        };
        *slot = WaitMemberProgress {
            observation: Some(observation.clone()),
            ..Default::default()
        };
        if wakeup.members.is_none() && !staged {
            waits::record_ready_event(
                db,
                &link.item.chat_id,
                &wakeup.id,
                "GitHub result changed",
                serde_json::to_value(observation)?,
                Some(member),
            )?;
        } else if let Some(results) = wakeup
            .progress
            .observation
            .as_mut()
            .and_then(|observation| observation.members.as_mut())
        {
            results[index].result = Some(Box::new(observation));
        }
        changed = true;
    }
    if changed && staged {
        // Both prompt construction and admission compare this revised input.
        return db.set_as(&staged_key(&link.item.chat_id), wakeup, None);
    }
    if changed {
        waits::record_members(db, &mut owner, run)?;
        owner.touch(now());
        owner.save(db)?;
    }
    Ok(())
}

async fn refresh(s: &Service, probe: Probe, request: Value, run: Value) -> Result<()> {
    let started_at = now();
    let condition = waits::condition_from_wire(&request)?;
    // A membership outage behaves like any other failed read. Reschedule
    // without holding the first queue page or contacting GitHub.
    let result = async {
        if probe.member_only {
            s.memberships
                .verify_membership_since(s, std::time::Instant::now())
                .await?;
        }
        conditions::observe_with(s, &run, &condition, None, Some(probe.clone())).await
    }
    .await;
    // A group may have registered during the remote read. Join the
    // receipt queue before a changed head can settle an any-group.
    let _receipt = s.worker.lock_job_receipts(text(&run, "chatId")).await.0;
    s.store
        .transaction(move |db| {
            let Some(mut link) = db
                .kv_as::<Link>(&probe.key)?
                .filter(|link| link.revision == probe.revision)
            else {
                return Ok(());
            };
            // The revision fences this project. A different authorized
            // project may have advanced the same item during the read.
            if newer_read(db, &run, &condition, started_at)? {
                link.item.unavailable = true;
                return link.save(db, &probe.key, Some(now() + 10_000));
            }
            link.refreshing = false;
            // The run can have advanced while the HTTP request was in flight.
            let Some(run) = db.run(text(&run, "chatId"))? else {
                link.item.unavailable = true;
                return link.save(db, &probe.key, None);
            };
            let observed = result.ok().and_then(|(observation, authority)| {
                authority.authorize(db).ok()?;
                let source = observation.source?;
                source.authorize(db, &run, &request).ok()?;
                let raw = observation.result?;
                (text(&raw, "repository").eq_ignore_ascii_case(&link.item.repository)
                    && raw["kind"] == link.item.kind
                    && raw["number"] == link.item.number)
                    .then_some((source, raw))
            });
            if let Some((source, raw)) = &observed
                && raw["state"] == "completed"
                && let Ok(snapshot) = serde_json::from_value::<Snapshot>(raw.clone())
                && snapshot.baseline.is_object()
            {
                link.pending.clear();
                refresh_aliases(db, &run, &request, Evidence::Snapshot(&snapshot))?;
                publish(&mut link, snapshot, source.clone());
                if link.authorize(db, &run).is_ok() {
                    reconcile_refresh(db, &run, &mut link, Refresh::Shared(Some(raw)), started_at)?;
                }
            } else {
                // A failed refresh also supersedes an older observation
                // still waiting on another group member before registration.
                let partial = observed.and_then(|(source, raw)| {
                    if raw["state"] != "unavailable" || !raw["headSha"].is_string() {
                        return None;
                    }
                    link.source = Some(source);
                    Some(raw)
                });
                if let Some(raw) = &partial {
                    refresh_aliases(db, &run, &request, Evidence::Partial(raw))?;
                } else if link.authorize(db, &run).is_ok() {
                    record_read(db, &run, &link.item.repository, &request)?;
                }
                if link.authorize(db, &run).is_ok() {
                    reconcile_refresh(
                        db,
                        &run,
                        &mut link,
                        Refresh::Shared(partial.as_ref()),
                        started_at,
                    )?;
                }
                link.item.unavailable = true;
            }
            let watching = link.reminders.values().any(|r| !r.events.is_empty());
            let next = if watching {
                Some(now() + 60_000)
            } else if link.item.unavailable {
                Some(now() + 300_000)
            } else {
                None
            };
            link.save(db, &probe.key, next)
        })
        .await
}

/// Public for the installation integration harness, like the wait observer.
pub async fn poll_once(s: &Service) -> Result<()> {
    let probes = s
        .store
        .read_snapshot(|db| {
            let mut stmt = db.0.prepare_cached(
                "SELECT data FROM kv WHERE key>=? AND key<? ORDER BY key LIMIT 16",
            )?;
            let keys = stmt.query_map(
                rusqlite::params![DUE, format!("{DUE}{:015}:", now() + 1)],
                |row| row.get::<_, String>(0),
            )?;
            let mut probes = Vec::new();
            for row in keys {
                let key: String = serde_json::from_str(&row?)?;
                let Some(link) = db.kv_as::<Link>(&key)? else {
                    continue;
                };
                let run = db.run(&link.item.chat_id)?.unwrap_or(Value::Null);
                let request = link.request();
                probes.push((
                    Probe {
                        member_only: !link.pending.contains("")
                            && !link
                                .reminders
                                .values()
                                .any(|r| !r.member && !r.events.is_empty()),
                        key,
                        revision: link.revision,
                    },
                    request,
                    run,
                ));
            }
            Ok(probes)
        })
        .await?;
    let results = stream::iter(probes)
        .map(|(probe, request, run)| refresh(s, probe, request, run))
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
    for result in results {
        result?;
    }
    Ok(())
}

/// Revoke a continuation without resuming the agent or blocking its queue.
/// The observer, the launch transaction and the credential scope independently
/// reject stale permissions, including while this maintenance pass is pending.
async fn cancel_revoked(s: &Service) -> Result<()> {
    let ids = s
        .store
        .read(|db| {
            let mut stmt = db.0.prepare_cached(
                "SELECT DISTINCT w.chat_id FROM durable_wakeups w
                 JOIN wait_conditions c ON c.wakeup_key=w.key
                 WHERE c.plugin_id='github' AND c.condition_type='github_follow'",
            )?;
            Ok(stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await?;
    if ids.is_empty() {
        return Ok(());
    }
    s.store
        .transaction(move |db| {
            for id in ids {
                let Some(mut chat) = db.conversation(&id)? else {
                    continue;
                };
                if let Some(run) = db.run(&id)?
                    && !authorized_wait(db, &chat, &run)?
                {
                    chat.wakeup = None;
                    db.save_conversation(&chat)?;
                }
            }
            Ok(())
        })
        .await
}

pub(crate) async fn maintain(s: Arc<Service>) {
    let mut timer = tokio::time::interval(Duration::from_secs(10));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            _ = timer.tick() => {},
            () = s.plugins.github_changed.notified() => {},
        }
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            result = async { cancel_revoked(&s).await?; poll_once(&s).await } => {
                if let Err(error) = result {
                    tracing::warn!(message = error.message, "GitHub link observation failed");
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_fixture::DbRunFixture;

    #[tokio::test]
    async fn a_revised_staged_input_invalidates_the_prepared_plan_at_admission() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let wake = "github-follow:waiting";
                let run = db.add_run_fixture(&json!({
                    "id": "run",
                    "status": "queued",
                    "snapshot": { "agent": { "id": "agent" } },
                    "chatExecution": { "messageId": wake, "text": "Resume the wait" },
                    "waitInputId": wake,
                }))?;
                let mut input = json!({
                    "id": wake, "messageId": "previous", "reason": "Wait", "seconds": 1,
                    "createdAt": 1, "wakeAt": 1001, "observation":{"state":"completed"},
                });
                db.event(
                    "run",
                    &cairn_contracts::EventKind::ChatWakeup,
                    "",
                    Some(&input),
                )?;
                let prepared =
                    crate::chats::continuation::append_wait_input(db, &mut run.clone())?.unwrap();
                prepared.authorize(db, &run)?;
                input["observation"]["state"] = "superseded".into();
                db.set(&staged_key("run"), &input, None)?;
                assert_eq!(prepared.authorize(db, &run).unwrap_err().status, 409);
                let mut latest = run.clone();
                crate::chats::continuation::append_wait_input(db, &mut latest)?;
                assert!(text(&latest["chatExecution"], "text").contains("superseded"));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn revoked_link_cannot_dispatch_from_an_already_journaled_wakeup() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let wake = "github-follow:revoked";
                let mut run = db.add_run_fixture(&json!({
                    "id": "run",
                    "taskId": "chat",
                    "status": "queued",
                    "snapshot": { "agent": { "id": "agent" } },
                    "chatExecution": { "messageId": wake, "text": "Resume the wait" },
                    "waitInputId": wake,
                }))?;
                let condition = waits::condition_from_wire(&json!({
                    "type":"github_follow","pluginId":"github","kind":"pull",
                    "projectId":"project","number":7
                }))?;
                db.event(
                    "run",
                    &cairn_contracts::EventKind::ChatWakeup,
                    "",
                    Some(&json!({
                        "id": wake, "messageId": "previous", "reason": "Wait", "seconds": 1,
                        "createdAt": 1, "wakeAt": 1001, "condition": condition,
                        "observation":{"state":"timed_out"},
                    })),
                )?;
                let denied = crate::chats::continuation::append_wait_input(db, &mut run)
                    .err()
                    .unwrap();
                assert_eq!(denied.status, 409);
                Ok(())
            })
            .await
            .unwrap();
    }
}
