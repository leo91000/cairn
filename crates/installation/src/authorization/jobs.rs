//! Private authority for accepted management work, never a transport credential.
use super::*;
use crate::{chats::Conversation, error::required, validation::text};
use cairn_contracts::{ConversationLifecycle, RunStatus};
use serde_json::Value;
use std::sync::Weak;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct Jobs(Mutex<Vec<Weak<Accepted>>>);

impl Jobs {
    fn register(&self, job: &Arc<Accepted>) {
        let mut jobs = self.0.lock().unwrap();
        jobs.retain(|job| job.strong_count() > 0);
        jobs.push(Arc::downgrade(job));
    }

    pub(crate) fn revoke_run(&self, id: &str) {
        self.revoke(|job| job.run_id == id || job.requesters.iter().any(|p| p.run_id == id));
    }

    pub(crate) fn revoke_chat(&self, id: &str) {
        self.revoke(|job| {
            job.chat.as_ref().is_some_and(|c| c.id == id)
                || job.requesters.iter().any(|p| p.chat.id == id)
        });
    }

    fn revoke(&self, matches: impl Fn(&Accepted) -> bool) {
        self.0.lock().unwrap().retain(|weak| {
            let Some(job) = weak.upgrade() else {
                return false;
            };
            if matches(&job) {
                job.stop.cancel();
            }
            true
        });
    }
}

struct Instance {
    id: String,
    revision: String,
    enabled: bool,
    plugin: String,
    active: Option<String>,
    digest: Option<String>,
}

struct Profile {
    id: String,
    revision: String,
    instances: Vec<Instance>,
}

impl Profile {
    fn capture(db: &Db<'_>, id: &str) -> Result<Self> {
        let profile = required(db.agent(id)?, "Initiating agent removed")?;
        let mut instances = Vec::new();
        for grant in db.agent_plugin_grants(id)?.grants {
            let instance = required(
                db.plugin_instance(&grant.instance_id.to_string())?,
                "Plugin instance removed",
            )?;
            let package = db.plugin_package(&instance.plugin_id)?;
            let digest = package
                .active
                .as_ref()
                .and_then(|v| package.approvals.get(v))
                .cloned();
            instances.push(Instance {
                id: instance.id,
                revision: instance.revision,
                enabled: instance.enabled,
                plugin: instance.plugin_id,
                active: package.active,
                digest,
            });
        }
        Ok(Self {
            id: id.into(),
            revision: profile.revision,
            instances,
        })
    }

    fn authorize(&self, db: &Db<'_>) -> Result<()> {
        if required(db.agent(&self.id)?, "Initiating agent removed")?.revision != self.revision {
            return Err(revoked());
        }
        for expected in &self.instances {
            let instance = required(db.plugin_instance(&expected.id)?, "Plugin instance removed")?;
            let package = db.plugin_package(&expected.plugin)?;
            let digest = package
                .active
                .as_ref()
                .and_then(|v| package.approvals.get(v));
            if instance.revision != expected.revision
                || instance.enabled != expected.enabled
                || package.active != expected.active
                || digest != expected.digest.as_ref()
            {
                return Err(revoked());
            }
        }
        Ok(())
    }
}

// A descendant may start fresh work while an ancestor remains stopped.
// Only cancellation of a different turn or a new stop revokes that work.
#[derive(PartialEq)]
struct CancelledTurn {
    message: Value,
    requested_at: Value,
}

fn cancelled_turn(run: &Value) -> Option<CancelledTurn> {
    (!run["cancelRequestedAt"].is_null() || run["status"] == RunStatus::Cancelled).then(|| {
        CancelledTurn {
            message: crate::waits::execution_id(run).clone(),
            requested_at: run["cancelRequestedAt"].clone(),
        }
    })
}

struct Requester {
    prior_stop: Option<CancelledTurn>,
    chat: Conversation,
    run_id: String,
    profile: Profile,
}

pub(crate) struct Accepted {
    run_id: String,
    agent: Value,
    profile: Profile,
    chat: Option<Conversation>,
    requesters: Vec<Requester>,
    native: Vec<(&'static str, Value)>,
    stop: CancellationToken,
}

fn revoked() -> Error {
    Error::forbidden("The accepted job's initiating authority was revoked.")
}

impl Accepted {
    pub(crate) fn agent_id(&self) -> &str {
        &self.profile.id
    }

    pub(crate) fn requester_profiles(&self) -> Vec<(String, String)> {
        self.requesters
            .iter()
            .map(|requester| {
                (
                    requester.profile.id.clone(),
                    requester.profile.revision.clone(),
                )
            })
            .collect()
    }

    pub(crate) async fn capture(s: &Service, bearer: &str) -> Result<Arc<Self>> {
        let bearer = bearer.to_owned();
        // Register on the writer before a concurrent stop can commit and
        // signal its jobs. The remote proof is still checked outside the lock.
        let jobs = s.accepted_jobs.clone();
        let job = s
            .store
            .transaction(move |db| {
                // Capture only from a currently valid request, before its bearer expires.
                let run = crate::installation_mcp::authorize_in(db, &bearer)?;
                let run_id = text(&run, "chatId").to_owned();
                let chat = db.conversation(&run_id)?;
                let requesters = crate::delegation::tree::ancestors(db, &run_id)?
                    .into_iter()
                    .map(|parent| {
                        let run = required(db.run(&parent.id)?, "Requesting run removed")?;
                        Ok(Requester {
                            prior_stop: cancelled_turn(&run),
                            profile: Profile::capture(db, &parent.agent_id)?,
                            run_id: parent.id.clone(),
                            chat: parent,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let agent = run["snapshot"]["agent"].clone();
                let profile = Profile::capture(db, text(&agent, "id"))?;
                let native = [
                    "nativePrincipals",
                    "nativeAuthorityNodes",
                    "nativeParentChatId",
                    "nativeParentAccess",
                    "nativeProvenanceUnknown",
                    "nativePluginGrants",
                ]
                .into_iter()
                .map(|field| (field, run[field].clone()))
                .collect();
                let job = Arc::new(Self {
                    run_id,
                    agent,
                    profile,
                    chat,
                    requesters,
                    native,
                    stop: CancellationToken::new(),
                });
                jobs.register(&job);
                Ok(job)
            })
            .await?;
        job.recheck(s).await?;
        Ok(job)
    }

    pub(crate) fn authorize(&self, db: &Db<'_>) -> Result<()> {
        if self.stop.is_cancelled() {
            return Err(revoked());
        }
        let result = self.check(db);
        if result.is_err() {
            self.stop.cancel();
        }
        result
    }

    fn check(&self, db: &Db<'_>) -> Result<()> {
        let run = required(db.run(&self.run_id)?, "Initiating run removed")?;
        if !run["cancelRequestedAt"].is_null()
            || run["status"] == RunStatus::Cancelled
            || !crate::installation_mcp::agent_allowed(&self.agent, &run["snapshot"]["agent"])
            || self
                .native
                .iter()
                .any(|(field, expected)| &run[*field] != expected)
        {
            return Err(revoked());
        }
        self.profile.authorize(db)?;
        let current = required(
            db.agent_snapshot(&self.profile.id)?,
            "Initiating agent removed",
        )?;
        if crate::service::policy(&self.agent)["installation"] != true
            || !crate::installation_mcp::agent_allowed(&current, &self.agent)
        {
            return Err(revoked());
        }
        if let Some(chat) = &self.chat {
            let current = required(
                db.conversation(&chat.id)?,
                "Initiating conversation removed",
            )?;
            if current.lifecycle != ConversationLifecycle::Active
                || current.created_at != chat.created_at
                || current.agent_id != chat.agent_id
                || current.requested_by != chat.requested_by
            {
                return Err(revoked());
            }
        }
        crate::delegation::authorize_run(db, &run)?;
        for parent in &self.requesters {
            let parent_chat = required(
                db.conversation(&parent.chat.id)?,
                "Requesting conversation removed",
            )?;
            let parent_run = required(db.run(&parent.run_id)?, "Requesting run removed")?;
            if parent_chat.lifecycle != ConversationLifecycle::Active
                || parent_chat.created_at != parent.chat.created_at
                || parent_chat.requested_by != parent.chat.requested_by
                || parent_chat.agent_id != parent.profile.id
                || cancelled_turn(&parent_run)
                    .is_some_and(|stop| Some(&stop) != parent.prior_stop.as_ref())
            {
                return Err(revoked());
            }
            parent.profile.authorize(db)?;
        }
        Ok(())
    }

    pub(crate) async fn recheck(self: &Arc<Self>, s: &Service) -> Result<()> {
        let proof = self.clone();
        s.store.read(move |db| proof.authorize(db)).await?;
        let mut child = &self.profile.id;
        for parent in &self.requesters {
            let proof = self.clone();
            let authority = Authority::default().with_guard(move |db| proof.authorize(db));
            let coverage = crate::plugins::grants::check_coverage_authorized(
                s,
                &parent.profile.id,
                child,
                Some(authority),
            )
            .await?;
            child = &parent.profile.id;
            let proof = self.clone();
            s.store
                .read(move |db| {
                    proof.authorize(db)?;
                    coverage.authorize(db)
                })
                .await?;
        }
        Ok(())
    }

    pub(super) async fn cancelled(&self) {
        self.stop.cancelled().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_grant_fixture::{Fixture, contribution, support};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Clone, Copy)]
    enum AcceptedSourceCase {
        Complete,
        Ancestry,
        Grant,
        Delete,
        Delivery,
    }

    impl AcceptedSourceCase {
        fn label(self) -> &'static str {
            match self {
                Self::Complete => "complete",
                Self::Ancestry => "ancestry",
                Self::Grant => "grant",
                Self::Delete => "delete",
                Self::Delivery => "delivery",
            }
        }
    }

    #[derive(Clone, Copy)]
    enum OperationState {
        Running,
        Completed,
        Failed,
        Cancelled,
        Missing,
        Other,
    }

    impl OperationState {
        fn from_value(value: &Value) -> Self {
            match value["state"].as_str() {
                Some("running") => Self::Running,
                Some("completed") => Self::Completed,
                Some("failed") => Self::Failed,
                Some("cancelled") => Self::Cancelled,
                None => Self::Missing,
                Some(_) => Self::Other,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Running => "running",
                Self::Completed => "completed",
                Self::Failed => "failed",
                Self::Cancelled => "cancelled",
                Self::Missing => "missing",
                Self::Other => "other",
            }
        }
    }

    async fn accepted() -> (Fixture, String, Value, Authorization) {
        let (f, bearer) = Fixture::delegated_manager().await;
        let run = crate::installation_mcp::authorize(&f.s, &bearer)
            .await
            .unwrap();
        let job = crate::installation_mcp::management_authorization(&f.s, Some(&bearer))
            .await
            .unwrap()
            .accepted()
            .await
            .unwrap();
        (f, bearer, run, job)
    }

    async fn complete(f: &Fixture, run: &Value) {
        f.s.store
            .change_run(
                text(run, "chatId"),
                crate::runs::RunChanges::status(RunStatus::Succeeded),
            )
            .await
            .unwrap();
        f.s.mcps
            .revoke_run(&f.s, text(run, "chatId"))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn normal_completion_retains_only_the_accepted_job_not_its_transport() {
        let (f, bearer, run, job) = accepted().await;
        complete(&f, &run).await;
        assert!(
            crate::installation_mcp::authorize(&f.s, &bearer)
                .await
                .is_err()
        );
        job.recheck().await.unwrap();
        f.s.store
            .transaction(move |db| job.authorize(db))
            .await
            .unwrap();
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn completed_jobs_recheck_semantic_delegation_after_an_async_wait() {
        let (f, _, run, job) = accepted().await;
        complete(&f, &run).await;
        job.recheck().await.unwrap();
        f.moved_parent.store(true, Ordering::SeqCst);
        assert_eq!(job.recheck().await.unwrap_err().status, 403);
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn completed_jobs_cannot_adopt_reduced_grants_or_changed_instances() {
        for change in ["child", "requester", "instance"] {
            let (f, _, run, job) = accepted().await;
            complete(&f, &run).await;
            match change {
                "child" => {
                    f.remove_for(text(&run["snapshot"]["agent"], "id")).await;
                }
                "requester" => {
                    f.set(json!([contribution(
                        "tool",
                        "grant_probe_other",
                        support()
                    )]))
                    .await;
                }
                _ => f.marker("changed-after-acceptance").await,
            }
            assert_eq!(job.recheck().await.unwrap_err().status, 403, "{change}");
            f.s.shutdown.cancel();
        }
    }

    #[tokio::test]
    async fn explicit_stop_revokes_completed_jobs_even_if_the_chat_resumes() {
        let (f, _, run, job) = accepted().await;
        let run_id = text(&run, "chatId").to_owned();
        let chat =
            f.s.store
                .read(move |db| db.conversation(&run_id))
                .await
                .unwrap()
                .unwrap();
        complete(&f, &run).await;
        f.s.worker
            .stop_chat_live(&f.s, &chat.id, Authorization::default())
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), job.cancelled())
            .await
            .unwrap();
        assert_eq!(job.recheck().await.unwrap_err().status, 403);
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn a_prior_requester_stop_does_not_revoke_a_freshly_accepted_job() {
        let (f, bearer) = Fixture::delegated_manager().await;
        f.s.worker
            .stop_chat_live(&f.s, &f.run, Authorization::default())
            .await
            .unwrap();
        let run = crate::installation_mcp::authorize(&f.s, &bearer)
            .await
            .unwrap();
        let child = text(&run, "chatId").to_owned();
        let root = f.run.clone();
        // Model a resumed middle task with a fresh child under a stopped root.
        f.s.store
            .transaction(move |db| {
                let middle = db.lineage(&child)?.unwrap().chat_id;
                db.save_lineage(
                    &middle,
                    Some(&cairn_contracts::ConversationRequester {
                        chat_id: root,
                        request_id: None,
                    }),
                )
            })
            .await
            .unwrap();
        crate::installation_mcp::authorize(&f.s, &bearer)
            .await
            .unwrap();
        let job = Accepted::capture(&f.s, &bearer).await.unwrap();
        complete(&f, &run).await;
        job.recheck(&f.s).await.unwrap();

        f.s.worker
            .stop_chat_live(&f.s, &f.run, Authorization::default())
            .await
            .unwrap();
        assert_eq!(job.recheck(&f.s).await.unwrap_err().status, 403);
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn requester_deletion_revokes_without_an_own_agent_fallback() {
        let (f, _, run, job) = accepted().await;
        let run_id = text(&run, "chatId").to_owned();
        let chat =
            f.s.store
                .read(move |db| db.conversation(&run_id))
                .await
                .unwrap()
                .unwrap();
        complete(&f, &run).await;
        let requester = chat.requested_by.unwrap();
        f.s.chat_delete_live(&requester.chat_id, true, Authorization::default())
            .await
            .unwrap();
        assert_eq!(job.recheck().await.unwrap_err().status, 403);
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn retention_preserves_additional_guards_and_does_not_consume_admission_callbacks() {
        let (f, bearer) = Fixture::delegated_manager().await;
        let allowed = Arc::new(AtomicBool::new(true));
        let check = allowed.clone();
        let authority = crate::installation_mcp::management_authorization(&f.s, Some(&bearer))
            .await
            .unwrap()
            .with_guard(move |_| {
                if check.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(revoked())
                }
            });
        let job = authority.accepted().await.unwrap();
        allowed.store(false, Ordering::SeqCst);
        assert_eq!(job.recheck().await.unwrap_err().status, 403);
        let called = Arc::new(AtomicBool::new(false));
        let callback = called.clone();
        let request = Authorization::once(move |_| {
            assert!(!callback.swap(true, Ordering::SeqCst));
            Ok(())
        });
        let detached = request.clone().accepted().await.unwrap();
        assert!(!called.load(Ordering::SeqCst));
        f.s.store
            .transaction(move |db| request.authorize(db))
            .await
            .unwrap();
        f.s.store
            .transaction(move |db| detached.authorize(db))
            .await
            .unwrap();
        assert!(called.load(Ordering::SeqCst));
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn opaque_execution_authorities_cannot_be_reconstructed_as_jobs() {
        let (f, bearer) = Fixture::delegated_manager().await;
        let (_, authority) = crate::installation_mcp::authorize_with_authority(&f.s, &bearer)
            .await
            .unwrap();
        assert_eq!(
            Authorization::live(&f.s, authority)
                .accepted()
                .await
                .err()
                .unwrap()
                .status,
            403
        );
        f.s.shutdown.cancel();
    }

    #[tokio::test]
    async fn accepted_source_jobs_keep_the_original_invocation_after_normal_completion() {
        for (change, case) in [
            ("complete", AcceptedSourceCase::Complete),
            ("ancestry", AcceptedSourceCase::Ancestry),
            ("grant", AcceptedSourceCase::Grant),
            ("delete", AcceptedSourceCase::Delete),
            ("delivery", AcceptedSourceCase::Delivery),
        ] {
            let (f, bearer) = Fixture::delegated_manager().await;
            let installed = crate::common::package_install(&f.s, &json!({
                "manifest": {
                    "id": "retained-source",
                    "name": "Retained source",
                    "version": "1",
                    "apiVersion": 2,
                    "agentAccess": {},
                    "capabilities": ["http"],
                    "hosts": ["service.example.test"],
                    "projectSources": [{
                        "name": "repositories",
                        "title": "Repositories",
                    }],
                },
                "source": r#"return { projects = function(input)
                    cairn.http.request({instance=input.instance.id,url="https://service.example.test/hold"})
                    cairn.http.request({instance=input.instance.id,url="https://service.example.test/upload"})
                    return {items=cairn.array({{id="private",name="Private repository"}})}
                end }"#,
            })).await.unwrap();
            crate::common::package_approve(
                &f.s,
                "retained-source",
                "1",
                text(&installed, "digest"),
            )
            .await
            .unwrap();
            let instance = crate::common::save_plugin(
                &f.s,
                "retained-source",
                &json!({
                    "name": "Source",
                    "enabled": true,
                }),
                None,
            )
            .await
            .unwrap();
            let caller = crate::installation_mcp::authorize(&f.s, &bearer)
                .await
                .unwrap();
            for agent in [
                crate::config::MAIN_AGENT_ID,
                text(&caller["snapshot"]["agent"], "id"),
            ] {
                let current = f.api("GET", json!({ "agentId": agent })).await.unwrap();
                let mut grants = current["grants"].as_array().unwrap().clone();
                grants.push(json!({
                    "instanceId": instance["id"],
                    "access": {
                        "type": "selected",
                        "contributions": [contribution(
                            "projectSource",
                            "repositories",
                            json!([]),
                        )],
                    },
                }));
                f.api(
                    "PUT",
                    json!({
                        "agentId": agent,
                        "revision": current["revision"],
                        "grants": grants,
                        "runCredentialInstances": [],
                    }),
                )
                .await
                .unwrap();
            }
            let pending = crate::capabilities::resource_operation("list_source_projects")
                .unwrap()
                .invoke(
                    &f.s,
                    json!({
                        "pluginId": "retained-source",
                        "source": "repositories",
                        "instance": instance["id"],
                    }),
                    crate::capabilities::ResumeContext::Installation(bearer.clone()),
                )
                .await
                .unwrap();
            let operation = text(&pending, "operation");
            let phase_started = tokio::time::Instant::now();
            if tokio::time::timeout(std::time::Duration::from_secs(10), f.entered.notified())
                .await
                .is_err()
            {
                let elapsed_ms = phase_started.elapsed().as_millis();
                let operation_state =
                    f.s.plugins
                        .operations
                        .get(operation)
                        .map_or(OperationState::Missing, |state| {
                            OperationState::from_value(&state)
                        });
                panic!(
                    "case={} phase=handler_entry elapsed_ms={} timeout_ms=10000 operation_state={}",
                    case.label(),
                    elapsed_ms,
                    operation_state.label(),
                );
            }
            if change != "delivery" {
                complete(&f, &caller).await;
            }
            match change {
                "ancestry" => f.moved_parent.store(true, Ordering::SeqCst),
                "grant" => {
                    f.remove_for(text(&caller["snapshot"]["agent"], "id")).await;
                }
                "delete" => {
                    let run_id = text(&caller, "chatId").to_owned();
                    let chat =
                        f.s.store
                            .read(move |db| db.conversation(&run_id))
                            .await
                            .unwrap()
                            .unwrap();
                    f.s.chat_delete_live(
                        &chat.requested_by.unwrap().chat_id,
                        true,
                        Authorization::default(),
                    )
                    .await
                    .unwrap();
                }
                _ => {}
            }
            if change == "complete" {
                f.hold_upload.store(true, Ordering::SeqCst);
            }
            f.release.notify_one();
            if change == "complete" {
                tokio::select! {
                    () = f.upload_entered.notified() => {},
                    result = f.s.plugins.operations.wait_for_task(operation) => {
                        panic!("source job exited before the upload barrier: {result:?}");
                    },
                }
            }

            let completion = f.s.plugins.operations.wait_for_task(operation);
            tokio::pin!(completion);
            if change == "complete" {
                tokio::time::pause();
                assert!(
                    std::future::poll_fn(|cx| {
                        std::task::Poll::Ready(std::future::Future::poll(completion.as_mut(), cx))
                    })
                    .await
                    .is_pending()
                );
                // A valid HTTP request can outlast the old ten-second fixture
                // deadline while remaining inside its real fifteen-second budget.
                tokio::time::advance(std::time::Duration::from_secs(11)).await;
                assert!(
                    std::future::poll_fn(|cx| {
                        std::task::Poll::Ready(std::future::Future::poll(completion.as_mut(), cx))
                    })
                    .await
                    .is_pending(),
                    "a valid HTTP request may remain running beyond the fixture's ten seconds"
                );
                tokio::time::resume();
                f.upload_release.notify_one();
            }
            let result = completion.await.unwrap();
            assert_eq!(
                result["state"],
                if matches!(change, "complete" | "delivery") {
                    "completed"
                } else {
                    "failed"
                },
                "case={} phase=terminal_state_assertion",
                case.label(),
            );
            assert_eq!(
                f.uploads.load(Ordering::SeqCst),
                usize::from(matches!(change, "complete" | "delivery")),
                "{change}"
            );
            if change == "delivery" {
                let read =
                    crate::capabilities::plugin_package_operation("get_plugin_operation").unwrap();
                let input = json!({ "operationId": operation });
                let response = read
                    .invoke(
                        &f.s,
                        input.clone(),
                        crate::capabilities::ResumeContext::Installation(bearer.clone()),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    response["result"]["page"]["items"][0]["name"],
                    "Private repository"
                );
                f.remove_for(text(&caller["snapshot"]["agent"], "id")).await;
                assert!(
                    crate::installation_mcp::authorize(&f.s, &bearer)
                        .await
                        .is_ok()
                );
                let error = read
                    .invoke(
                        &f.s,
                        input,
                        crate::capabilities::ResumeContext::Installation(bearer.clone()),
                    )
                    .await
                    .unwrap_err();
                assert_eq!(error.status, 403);
            } else {
                assert!(
                    crate::installation_mcp::authorize(&f.s, &bearer)
                        .await
                        .is_err()
                );
            }
            f.s.shutdown.cancel();
        }
    }
}
