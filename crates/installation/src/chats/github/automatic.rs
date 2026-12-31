//! Agent links and branch discovery use the same project, account and removal
//! rules as inferred waits. No chat text or command output is parsed for URLs.
use super::*;
use crate::{auth::hex_digest, plugins::agents, project_workspaces};

pub(crate) fn tool() -> Value {
    json!({
        "name": "link_github_item",
        "description": "Associate a GitHub pull request or issue you are working on with this conversation. Use its authorized project and exact owner/name. This does not start a watch, edit GitHub or restore a removed link.",
        "inputSchema": {
            "type": "object",
            "required": ["projectId", "repository", "kind", "number"],
            "additionalProperties": false,
            "properties": {
                "projectId": { "type": "string", "format": "uuid" },
                "repository": { "type": "string", "maxLength": 201 },
                "kind": { "type": "string", "enum": ["issue", "pull"] },
                "number": { "type": "integer", "minimum": 1, "maximum": i32::MAX }
            }
        }
    })
}

pub(crate) async fn link(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    if !jsonschema::is_valid(&tool()["inputSchema"], input) {
        return Err(Error::bad(
            "Supply a GitHub project, repository, kind and number.",
        ));
    }
    let project = text(input, "projectId").to_owned();
    crate::validation::uuid(&project)?;
    let kind = text(input, "kind").to_owned();
    let number = input["number"]
        .as_i64()
        .ok_or_else(|| Error::bad("Invalid number."))? as i32;
    let repo = text(input, "repository").to_owned();
    let (_, proof) = project_workspaces::authorize_with_proof(s, bearer).await?;
    let token = bearer.to_owned();
    s.store
        .transaction(move |db| {
            proof.authorize(db)?;
            let run = project_workspaces::authorize_in(db, &token)?;
            let chat = text(&run, "chatId");
            require_live(&conversation(db, chat)?)?;
            let current = repository(db, &run, &condition(&project, &kind, number))?;
            if crate::chats::planning(&run) || !repo.eq_ignore_ascii_case(&current) {
                return Err(Error::forbidden(
                    "Choose an authorized repository in a work turn.",
                ));
            }
            create(db, &run, &project, &kind, number, true, None)?;
            let linked = db
                .kv(&key(chat, &project, &kind, number, &current))?
                .is_some();
            Ok(json!({ "linked": linked, "previouslyRemoved": !linked }))
        })
        .await
}

/// Only stable identifiers cross into the model. Never include a person's
/// reminders, titles, remote text or a potentially stale approval.
pub(crate) fn context(db: &Db<'_>, run: &Value) -> Result<String> {
    let chat = text(run, "chatId");
    if chat.is_empty()
        || !run["chatExecution"].is_object()
        || run["snapshot"]["delegation"] == "comparison"
    {
        return Ok(String::new());
    }
    let mut result = String::new();
    if !crate::chats::planning(run)
        && !crate::chats::is_compaction(run)
        && project_workspaces::catalog(run)
            .iter()
            .any(|p| repository(db, run, &condition(text(p, "id"), "pull", 1)).is_ok())
    {
        result.push_str("Use cairn_workspace.link_github_item immediately after creating, taking over or pushing to a PR and when filing or taking on an issue, including via gh. Use the matching authorized project. Skip items only read, reviewed or mentioned. Respect removed links. Linking never requests a watch or authorizes a merge.");
    }
    let mut refs = Vec::new();
    for (_, link) in db.keys_as::<Link>(&format!("{LINKS}{chat}:"))? {
        if link.authorize(db, run).is_err() {
            continue;
        }
        let item = link.item;
        refs.push(format!("{} {}#{}", item.kind, item.repository, item.number));
        if refs.len() == 32 {
            break;
        }
    }
    if !refs.is_empty() {
        result.push_str("\nLinked GitHub references for this conversation (verify live state before acting, no additional authorization) — ");
        result.push_str(&refs.join(", "));
    }
    Ok(result)
}

pub struct Branch {
    pub project: String,
    pub fingerprint: String,
    pub head: String,
}

impl Branch {
    fn matching_pull(&self, repo: &str, base: &str, response: &Value) -> Option<i32> {
        if !text(response, "repository").eq_ignore_ascii_case(repo)
            || response["truncated"] != false
            || response["unreadable"] != 0
        {
            return None;
        }
        let mut matches = response["pullRequests"].as_array()?.iter().filter(|pr| {
            let branch = text(pr, "head");
            pr["state"] == "open"
                && pr["headSha"] == self.head
                && text(pr, "repository").eq_ignore_ascii_case(repo)
                && text(pr, "headRepository").eq_ignore_ascii_case(repo)
                && !branch.is_empty()
                && branch != base
                && branch.len() < 255
                && hex_digest(branch) == self.fingerprint
        });
        let number = i32::try_from(matches.next()?["number"].as_i64()?).ok()?;
        (number > 0 && matches.next().is_none()).then_some(number)
    }

    async fn discover(self, s: &Service, run: &Value) -> Result<()> {
        let project = self.project.clone();
        let caller = run.clone();
        let (repo, origin, base, grant) = s
            .store
            .read(move |db| {
                let repo = repository(db, &caller, &condition(&project, "pull", 1))?;
                let current = required(db.project(&project)?, "Project not found")?;
                Ok((
                    repo,
                    current.origin,
                    current.settings.base_branch,
                    conditions::github_grant(db, &caller)?,
                ))
            })
            .await?;
        if base.is_empty() || hex_digest(&base) == self.fingerprint {
            return Ok(());
        }

        // Query a bounded page by registered repository only. Local branch
        // names and commit IDs never become plugin inputs or network requests.
        let (response, snapshot) =
            agents::open_pulls(s, run, &self.project, &origin, &repo).await?;
        let Some(number) = self.matching_pull(&repo, &base, &response) else {
            return Ok(());
        };
        let chat = text(run, "chatId").to_owned();
        s.store
            .transaction(move |db| {
                snapshot.authorize(db)?;
                let live = required(db.run(&chat)?, "Conversation not found")?;
                require_live(&conversation(db, &chat)?)?;
                let project = required(db.project(&self.project)?, "Project not found")?;
                if project.settings.base_branch == base
                    && conditions::github_grant(db, &live)? == grant
                    && repository(db, &live, &condition(&self.project, "pull", number))? == repo
                {
                    create(db, &live, &self.project, "pull", number, true, None)?;
                }
                Ok(())
            })
            .await
    }
}

/// Resolve final checkout evidence only for the turn that supplied it.
pub async fn discover(s: &Service, chat: &str, turn: &str, branches: Vec<Branch>) {
    if branches.is_empty() || turn.is_empty() {
        return;
    }
    let Ok(run) = s.store.run(chat).await else {
        return;
    };
    if waits::execution_id(&run) != turn
        || crate::chats::planning(&run)
        || crate::chats::is_compaction(&run)
    {
        return;
    }
    let run = &run;
    stream::iter(branches)
        .for_each_concurrent(2, |branch| async move {
            // Missing grants and unreachable GitHub are both normal. Discovery
            // cannot change the outcome of an otherwise successful turn.
            let _ = branch.discover(s, run).await;
        })
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_open_pr_on_the_same_repository_branch_and_commit_matches() {
        let repo = "Example/Repo";
        let branch = Branch {
            project: id(),
            fingerprint: hex_digest("feature/x"),
            head: "a".repeat(40),
        };
        let pull = json!({
            "number":42, "repository":"example/repo", "headRepository":repo,
            "state":"open", "head":"feature/x", "headSha":branch.head,
        });
        let page = |pulls: Vec<Value>| json!({"repository":repo,"pullRequests":pulls, "truncated":false, "unreadable":0});
        let find = |response: &Value| branch.matching_pull(repo, "main", response);
        let one = page(vec![pull.clone()]);
        assert_eq!(find(&one), Some(42));
        for (field, value) in [("truncated", json!(true)), ("unreadable", json!(1))] {
            let mut incomplete = one.clone();
            incomplete[field] = value;
            assert_eq!(find(&incomplete), None);
            incomplete[field] = Value::Null;
            assert_eq!(find(&incomplete), None);
        }
        assert_eq!(branch.matching_pull(repo, "feature/x", &one), None);
        assert_eq!(find(&page(vec![pull.clone(), pull.clone()])), None);
        assert_eq!(find(&json!({"retryAfter":30})), None);
        for (field, bad) in [
            ("repository", "someone/repo"),
            ("headRepository", "fork/repo"),
            ("head", "feature/X"),
            ("headSha", &"b".repeat(40)),
            ("state", "closed"),
        ] {
            let mut other = pull.clone();
            other[field] = json!(bad);
            assert_eq!(find(&page(vec![other.clone()])), None);
            assert_eq!(find(&page(vec![other, pull.clone()])), Some(42));
        }
    }
}
