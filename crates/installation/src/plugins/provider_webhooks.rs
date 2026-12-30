//! The claimed installation registers bundled webhook sources with Beacon. A delivery
//! crosses the authenticated maintenance tunnel and enters the normal plugin queue.
use super::{connections::Connection, work};
use crate::{
    auth::InstallationRole,
    config::now,
    error::{Error, Result},
    http::Input,
    service::Service,
};
use cairn_protocol::provider_webhooks::{Delivery, Event, Provider, Source};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

const RECEIPT_MS: i64 = 3 * 86_400_000;

fn secret_key(id: &str) -> String {
    format!("github-webhook-secret:{id}")
}

pub(super) fn remove(db: &crate::store::Db<'_>, connection: &str) -> Result<()> {
    db.delete(&state_key(connection))?;
    db.delete(&format!("mcp-secret:{}", secret_key(connection)))
}

pub(super) fn reset_gmail_watch(db: &crate::store::Db<'_>, connection: &str) -> Result<()> {
    db.delete(&state_key(connection))?;
    for key in [
        "history",
        "watch",
        "timer",
        "timer:renew-watch",
        "timer:read-history",
        "timer:reconcile-history",
    ] {
        db.remove_plugin_storage(connection, key)?;
    }
    for timer in db.plugin_timers(connection, i64::MAX)? {
        db.remove_plugin_timer(&timer.id)?;
    }
    for event in db.plugin_events(connection, i64::MAX)? {
        if matches!(event.name.as_str(), "provider-ready" | "provider-webhook") {
            db.remove_plugin_event(&event.id)?;
        }
    }
    Ok(())
}

fn state_key(id: &str) -> String {
    format!("provider-webhook-state:{id}")
}

fn sha(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn fingerprint(source: &Source) -> Result<String> {
    Ok(sha(&serde_json::to_string(source)?))
}

fn setting<'a>(connection: &'a Connection, key: &str) -> &'a str {
    connection.settings[key].as_str().unwrap_or("")
}

pub(super) fn repositories(connection: &Connection) -> Vec<String> {
    let mut repositories = connection.settings["watchRepositories"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(40)
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    repositories.sort_unstable();
    repositories.dedup();
    repositories
}

fn source_id(namespace: &str, connection: &str, scope: &str) -> String {
    let mut bytes = [0; 16];
    let digest = Sha256::digest(format!("{namespace}:{connection}:{scope}"));
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes)
        .into_uuid()
        .to_string()
}

async fn owner_access(s: &Service) -> Result<Option<String>> {
    Ok(crate::relay::task_author_policy(s)
        .await?
        .map(|policy| policy.owner.access_id))
}

pub(super) async fn owns_gmail_watch(s: &Service, connection: &Connection) -> Result<bool> {
    Ok(owner_access(s).await?.as_deref() == connection.owner_access_id.as_deref())
}

async fn sources(s: &Service, connection: &Connection) -> Result<Vec<Source>> {
    if !connection.enabled {
        return Ok(Vec::new());
    }
    let rows = match connection.plugin_id.as_str() {
        "github" => {
            let saved = s
                .vault
                .get(&secret_key(&connection.id))
                .await?
                .unwrap_or_default();
            let Some(owner_access_id) = saved["ownerAccessId"].as_str() else {
                return Ok(Vec::new());
            };
            repositories(connection)
                .into_iter()
                .filter_map(|repository| {
                    let secret = saved["secrets"][&repository].as_str()?.to_owned();
                    Some(Source {
                        source_id: source_id("github-webhook", &connection.id, &repository),
                        connection_id: connection.id.clone(),
                        owner_access_id: owner_access_id.into(),
                        provider: Provider::Github { secret, repository },
                    })
                })
                .collect()
        }
        "gmail" if connection.settings["watchMail"] == true => {
            let Some(owner_access_id) = connection.owner_access_id.as_deref() else {
                return Ok(Vec::new());
            };
            let mailbox = setting(connection, "email").to_ascii_lowercase();
            let subscription = setting(connection, "pushSubscription");
            let topic = setting(connection, "pushTopic");
            let service_account = setting(connection, "pushServiceAccount").to_ascii_lowercase();
            if mailbox.is_empty()
                || topic.is_empty()
                || subscription.is_empty()
                || service_account.is_empty()
            {
                return Ok(Vec::new());
            }
            vec![Source {
                source_id: source_id("gmail-webhook", &connection.id, owner_access_id),
                connection_id: connection.id.clone(),
                owner_access_id: owner_access_id.into(),
                provider: Provider::Gmail {
                    mailbox,
                    topic: topic.into(),
                    subscription: subscription.into(),
                    service_account,
                },
            }]
        }
        _ => Vec::new(),
    };
    Ok(rows)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceStatus {
    verified_scopes: Vec<String>,
    invalid: bool,
}

/// Start once and reconcile when configuration or the authenticated tunnel changes.
/// Beacon delivers notifications between synchronizations. Retry failed syncs only.
pub(crate) async fn maintain(s: Arc<Service>) {
    let mut retry = Duration::from_secs(5);
    loop {
        let reconnect = s
            .plugins
            .provider_reconnected
            .swap(false, std::sync::atomic::Ordering::AcqRel);
        let result = tokio::select! {
            () = s.shutdown.cancelled() => return,
            result = synchronize(&s, reconnect) => result,
        };
        let delay = match result {
            Ok(()) => {
                retry = Duration::from_secs(5);
                None
            }
            Err(_) => {
                if reconnect {
                    s.plugins
                        .provider_reconnected
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                let delay = retry;
                retry = (retry * 2).min(Duration::from_secs(300));
                Some(delay)
            }
        };
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            () = s.plugins.provider_sources_changed.notified() => {},
            () = async { if let Some(delay) = delay { tokio::time::sleep(delay).await } else { std::future::pending().await } } => {},
        }
    }
}

struct Registration {
    fingerprint: String,
    verified: Vec<String>,
    gmail: bool,
    invalid: bool,
}

async fn synchronize(s: &Service, reconnect: bool) -> Result<()> {
    let _guard = s.plugins.provider_synchronization.lock().await;
    let mut selected = Vec::new();
    let connections = s.store.plugin_instances().await?;
    for connection in &connections {
        selected.extend(sources(s, connection).await?);
    }
    let Some(statuses) = crate::relay::synchronize_provider_webhooks(s, &selected).await? else {
        return Ok(());
    };
    let mut synced = BTreeMap::<String, BTreeMap<String, Registration>>::new();
    for source in selected {
        let fingerprint = fingerprint(&source)?;
        let registration = statuses.get(&source.source_id);
        synced.entry(source.connection_id).or_default().insert(
            source.source_id,
            Registration {
                fingerprint,
                verified: registration
                    .map(|status| status.verified_scopes.clone())
                    .unwrap_or_default(),
                gmail: matches!(source.provider, Provider::Gmail { .. }),
                invalid: registration.is_none_or(|status| status.invalid),
            },
        );
    }
    let stale = s
        .store
        .transaction(move |db| {
            let mut stale = false;
            for connection in &connections {
                let current =
                    record_registration(db, connection, synced.get(&connection.id), reconnect)?;
                stale |= !current;
            }
            Ok(stale)
        })
        .await?;
    if stale {
        s.plugins.provider_sources_changed.notify_one();
    }
    Ok(())
}

/// Record the provider state and enqueue Gmail readiness in one local transaction.
fn record_registration(
    db: &crate::store::Db<'_>,
    connection: &Connection,
    statuses: Option<&BTreeMap<String, Registration>>,
    reconnect: bool,
) -> Result<bool> {
    if !db
        .plugin_instance(&connection.id)?
        .is_some_and(|latest| latest.revision == connection.revision)
    {
        return Ok(false);
    }
    let key = state_key(&connection.id);
    let Some(statuses) = statuses else {
        db.delete(&key)?;
        return Ok(true);
    };
    let old = db.kv(&key)?.unwrap_or_default();
    let mut rows = serde_json::Map::new();
    for (id, registration) in statuses {
        let Registration {
            fingerprint,
            verified,
            gmail,
            invalid,
        } = registration;
        rows.insert(
            id.clone(),
            json!({"fingerprint":fingerprint,"verified":verified,"invalid":invalid}),
        );
        if *gmail
            && !*invalid
            && (reconnect
                || old[id]["fingerprint"] != fingerprint.as_str()
                || old[id]["invalid"] == true)
            && !db.provider_readiness_pending(&connection.id, id, fingerprint)?
        {
            work::enqueue(
                db,
                connection,
                "provider-ready",
                &json!({"sourceId":id,"configurationDigest":fingerprint}),
                None,
            )?;
        }
    }
    db.set(&key, &Value::Object(rows), None)?;
    Ok(true)
}

/// The dashboard and its existing Web, Android and plugin-management transports share
/// the same status. Only a browser owner can reveal the generated signing secret.
pub(super) async fn dashboard(
    s: &Service,
    connection: &Connection,
    owner_browser: bool,
) -> Result<Option<Value>> {
    if !matches!(connection.plugin_id.as_str(), "github" | "gmail") {
        return Ok(None);
    }
    let Some((origin, installation)) = crate::relay::beacon_address(&s.config.data_dir).await?
    else {
        return Ok(Some(
            json!({"type":"alert","tone":"warning","text":"Connect this installation to Beacon to receive webhooks for rules."}),
        ));
    };
    let configured = sources(s, connection).await?;
    let state = s
        .store
        .kv(&state_key(&connection.id))
        .await?
        .unwrap_or_default();
    let matches_config = |source: &Source| {
        fingerprint(source).is_ok_and(|id| state[&source.source_id]["fingerprint"] == id)
    };
    let verified = |source: &Source, scope: &str| {
        matches_config(source)
            && state[&source.source_id]["verified"]
                .as_array()
                .is_some_and(|values| values.iter().any(|value| *value == sha(scope)))
    };
    let mut children = Vec::new();
    if connection.plugin_id == "github" {
        children.push(json!({"type":"text","text":"A repository admin creates the JSON webhook and selects the events used by rules. For CI waits, select Workflow runs, Check runs, Check suites, Commit statuses and Pull requests. Select Pushes to prepare a project's next conversations as soon as its branch changes. A signed delivery confirms the URL and secret."}));
        children.push(json!({"type":"link","label":"GitHub webhook event names","url":"https://docs.github.com/en/webhooks/webhook-events-and-payloads"}));
        children.push(json!({"type":"list","empty":"Select repositories for rules in the connection settings.","items":repositories(connection).into_iter().map(|name| {
            let source_id = source_id("github-webhook", &connection.id, &name);
            let active = configured.iter().find(|source| source.source_id == source_id).is_some_and(|source| verified(source, &name));
            let (label, tone) = if !connection.enabled { ("Paused", "neutral") }
                else if active { ("Signed delivery received", "success") }
                else if state[&source_id]["invalid"] == true { ("Invalid source configuration", "danger") }
                else { ("Awaiting signed delivery", "warning") };
            let actions = if owner_browser && connection.enabled { json!([{"type":"button","action":"show-webhook-secret","label":"Webhook URL and secret","payload":{"repository":name}}]) } else { json!([]) };
            json!({"title":name,"badge":{"label":label,"tone":tone},"actions":actions})
        }).collect::<Vec<_>>()}));
    } else {
        let owner = owner_access(s).await?;
        if let Some(owner) = owner.as_deref() {
            let id = source_id("gmail-webhook", &connection.id, owner);
            let path = format!("{origin}/api/provider-webhooks/{installation}/{id}/gmail");
            children.push(json!({"type":"text","text":"Webhook URL"}));
            children.push(json!({"type":"code","text":path}));
        }
        let source = configured
            .iter()
            .find(|source| Some(source.owner_access_id.as_str()) == owner.as_deref());
        let message = if let Some(source) = source {
            let mailbox = setting(connection, "email").to_ascii_lowercase();
            if verified(source, &mailbox) {
                "Push delivery verified."
            } else if state[&source.source_id]["invalid"] == true {
                "Beacon rejected the Pub/Sub configuration. Check the subscription and service account."
            } else {
                "Awaiting authenticated Pub/Sub delivery."
            }
        } else {
            "Enable Mail for rules and save the topic, subscription and push service account as the installation owner."
        };
        children.push(json!({"type":"text","text":message}));
        children.push(json!({"type":"text","text":"Use the webhook URL for both the push endpoint and the token audience. Set up Pub/Sub in the same Google Cloud project as the Gmail OAuth app."}));
    }
    children.push(
        json!({"type":"button","action":"refresh-webhook-status","label":"Refresh webhook status"}),
    );
    Ok(Some(
        json!({"type":"section","title":"Webhook for rules","children":children}),
    ))
}

pub(super) async fn action(
    s: &Service,
    connection: &Connection,
    action: &str,
    payload: &Value,
    owner_browser: bool,
) -> Result<Option<Value>> {
    match (connection.plugin_id.as_str(), action) {
        ("github", "show-webhook-secret") if owner_browser => {
            if !connection.enabled {
                return Err(Error::conflict(
                    "Resume this connection before setting up its webhook.",
                ));
            }
            let repository = payload["repository"]
                .as_str()
                .filter(|name| repositories(connection).iter().any(|repo| repo == name))
                .ok_or_else(|| Error::bad("Select a repository watched by this connection."))?;
            let Some((origin, installation)) =
                crate::relay::beacon_address(&s.config.data_dir).await?
            else {
                return Err(Error::unavailable(
                    "Connect the installation to Beacon first.",
                ));
            };
            let _guard = s.plugins.provider_synchronization.lock().await;
            let owner = owner_access(s)
                .await?
                .ok_or_else(|| Error::unavailable("Connect the installation to Beacon first."))?;
            let key = secret_key(&connection.id);
            let mut values = s.vault.get(&key).await?.unwrap_or_default();
            if values["ownerAccessId"] != owner {
                values = json!({"ownerAccessId":owner,"secrets":{}});
            }
            let secret = if let Some(value) = values["secrets"][repository].as_str() {
                value.to_owned()
            } else {
                let secret = crate::auth::token();
                values["secrets"][repository] = json!(secret);
                let snapshot = connection.clone();
                let vault = s.vault.clone();
                s.store
                    .transaction(move |db| {
                        super::connections::authorize(db, &snapshot)?;
                        vault.set_in(db, &key, &values)
                    })
                    .await?;
                s.plugins.provider_sources_changed.notify_one();
                secret
            };
            drop(_guard);
            synchronize(s, false).await?;
            let source = source_id("github-webhook", &connection.id, repository);
            let url = format!("{origin}/api/provider-webhooks/{installation}/{source}/github");
            Ok(Some(
                json!({"notice":"Add this webhook in the repository’s settings.","view":[
                    {"type":"text","text":"Webhook URL"},
                    {"type":"code","text":url},
                    {"type":"text","text":"Signing secret"},
                    {"type":"code","text":secret},
                    {"type":"button","action":"refresh-webhook-status","label":"Back to webhook status"}
                ]}),
            ))
        }
        ("github", "show-webhook-secret") => Err(Error::forbidden(
            "Reveal this signing secret in the owner’s Cairn app.",
        )),
        ("github" | "gmail", "refresh-webhook-status") => {
            synchronize(s, false).await?;
            Ok(Some(json!({"notice":"Webhook status refreshed."})))
        }
        _ => Ok(None),
    }
}

fn receipt_key(source_id: &str, delivery_id: &str) -> String {
    format!("provider-webhook-receipt:{source_id}:{delivery_id}")
}

/// GitHub receives the same delivery ID on a replay. Release the local receipt
/// when the event is discarded or fails, in the same transaction as its removal.
pub(super) fn release_receipt(db: &crate::store::Db<'_>, payload: &Value) -> Result<()> {
    if let Some((source_id, id)) = payload["sourceId"].as_str().zip(payload["id"].as_str()) {
        db.delete(&receipt_key(source_id, id))?;
    }
    Ok(())
}

/// Projects whose configured branch a push of `repository` may have moved. The payload
/// only selects them: their refresh asks the remote, with each project's own access.
fn pushed_projects(
    db: &crate::store::Db<'_>,
    repository: &str,
    payload: &Value,
) -> Result<Vec<String>> {
    let Some(branch) = payload["ref"]
        .as_str()
        .and_then(|name| name.strip_prefix("refs/heads/"))
    else {
        return Ok(Vec::new());
    };
    let repository = repository.to_ascii_lowercase();
    Ok(db
        .projects()?
        .into_iter()
        .filter(|project| {
            project.settings.source_mode != "local"
                && project.settings.base_branch == branch
                && super::conditions::github_repository(&project.origin).as_ref()
                    == Some(&repository)
        })
        .map(|project| project.id.to_string())
        .collect())
}

pub(crate) async fn deliver(s: &Service, input: &Input) -> Result<Value> {
    if !input.identity.as_ref().is_some_and(|identity| {
        identity.role == InstallationRole::Owner
            && identity.account_id.is_empty()
            && identity.mcp_scopes.is_none()
    }) {
        return Err(Error::forbidden(
            "Webhook deliveries require Beacon maintenance authority.",
        ));
    }
    let delivery: Delivery = serde_json::from_value(input.body.clone())?;
    if delivery.expires_at <= now() {
        return Ok(Value::Null);
    }
    let Some(connection) = s.store.plugin_instance(&delivery.connection_id).await? else {
        return Ok(Value::Null);
    };
    let Some(source) = sources(s, &connection)
        .await?
        .into_iter()
        .find(|source| source.source_id == delivery.source_id)
    else {
        return Ok(Value::Null);
    };
    if fingerprint(&source)? != delivery.configuration_digest
        || owner_access(s).await?.as_deref() != Some(source.owner_access_id.as_str())
    {
        return Ok(Value::Null);
    }
    let receipt = receipt_key(&delivery.source_id, &delivery.id);
    let (changed, pushed) = s.store.transaction(move |db| {
        if delivery.expires_at <= now() {
            return Ok((false, Vec::new()));
        }
        if !db.plugin_instance(&connection.id)?.is_some_and(|latest| latest.revision == connection.revision) {
            return Err(Error::unavailable("Webhook source changed during admission. Retry against the current configuration."));
        }
        if db.kv(&receipt)?.is_some() {
            return Ok((false, Vec::new()));
        }
        let queues_hook = !matches!(&delivery.event, Event::GithubHint { .. });
        let repository_source = matches!(&delivery.event, Event::Github { .. }).then_some(delivery.source_id.as_str());
        if queues_hook && db.provider_queue_full(&connection.id, repository_source)? {
            return Err(Error::unavailable("Plugin webhook queue is full."));
        }
        let mut pushed = Vec::new();
        let notify = match (source.provider, delivery.event) {
            (Provider::Gmail { .. }, Event::Gmail) => {
                work::enqueue(db, &connection, "provider-webhook", &json!({"sourceId":delivery.source_id,"configurationDigest":delivery.configuration_digest}), None)?;
                false
            }
            (Provider::Github { repository: authorized, .. }, Event::Github { name, repository, payload })
                if authorized.eq_ignore_ascii_case(&repository) => {
                if name == "push" {
                    pushed = pushed_projects(db, &repository, &payload)?;
                }
                let event = json!({"id":delivery.id,"name":name,"repository":repository,"payload":payload,"sourceId":delivery.source_id,"configurationDigest":delivery.configuration_digest});
                work::enqueue(db, &connection, "provider-webhook", &event, None)?;
                // Beacon already sends a distinct CI hint for pull requests and workflows.
                matches!(name.as_str(), "issues" | "issue_comment" | "pull_request_review")
                    && super::conditions::github_webhook(db, &repository, &name, &payload)?
            }
            (Provider::Github { repository: authorized, .. }, Event::GithubHint { name, repository, payload })
                if authorized.eq_ignore_ascii_case(&repository) => {
                super::conditions::github_webhook(db, &repository, &name, &payload)?
            }
            _ => return Err(Error::bad("Webhook source and delivery do not match.")),
        };
        db.set(&receipt, &json!(true), Some(now() + RECEIPT_MS))?;
        Ok((notify, pushed))
    }).await?;
    if !pushed.is_empty() {
        s.archive_requests.add(pushed);
    }
    if changed {
        s.plugins.conditions_changed.notify_one();
    }
    Ok(Value::Null)
}

/// Connection revisions can change without altering a webhook's repository, mailbox
/// or credentials. Retain admitted work across that change under the current source.
pub(super) async fn still_configured(
    s: &Service,
    connection: &Connection,
    payload: &Value,
) -> Result<bool> {
    let Some(source_id) = payload["sourceId"].as_str() else {
        return Ok(false);
    };
    for source in sources(s, connection).await? {
        if source.source_id == source_id {
            return Ok(payload["configurationDigest"] == fingerprint(&source)?
                && owner_access(s).await?.as_deref() == Some(source.owner_access_id.as_str()));
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stale_registration_does_not_consume_first_gmail_readiness() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let mut stale = Connection::draft(&id, "gmail", json!({}), Vec::new());
        stale.name = "Original mailbox label".into();
        stale.enabled = true;
        stale.revision = uuid::Uuid::new_v4().to_string();
        let mut current = stale.clone();
        current.name = "New mailbox label".into();
        current.revision = uuid::Uuid::new_v4().to_string();
        let registration = BTreeMap::from([(
            id.clone(),
            Registration {
                fingerprint: "fingerprint".into(),
                verified: Vec::new(),
                gmail: true,
                invalid: false,
            },
        )]);
        store
            .transaction(move |db| {
                db.save_plugin_instance(&current)?;
                assert!(!record_registration(
                    db,
                    &stale,
                    Some(&registration),
                    false
                )?);
                assert!(db.kv(&state_key(&id))?.is_none());
                assert!(record_registration(
                    db,
                    &current,
                    Some(&registration),
                    false
                )?);
                for _ in 0..130 {
                    assert!(record_registration(
                        db,
                        &current,
                        Some(&registration),
                        true
                    )?);
                }
                let queued = db.plugin_events(&id, i64::MAX)?;
                assert_eq!(queued.len(), 1);
                assert_eq!(queued[0].name, "provider-ready");
                assert_eq!(queued[0].revision, current.revision);
                Ok(())
            })
            .await
            .unwrap();
    }
}
