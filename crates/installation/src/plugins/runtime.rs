//! One supervisor per enabled connection: a long-lived plugin worker, a second one
//! driving the package's socket if it has one, and a pump that delivers queued
//! events, due timers and completed replies to the script.
use super::{
    capabilities::{self, Context},
    connections::{self, Connection, ensure_owner, status, status_with},
    queues::Delivery,
    registry::{self, Package},
    work,
};
use crate::{
    config::now,
    error::{Error, Result},
    service::Service,
    validation::text,
};
use cairn_contracts::PluginState;
use cairn_plugin_host::{InvocationError, Session};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const ATTEMPTS: u32 = 5;

/// Token formats of active packages, masked in run output. Returns whether they loaded.
pub async fn load_secret_patterns(s: &Service) -> bool {
    let Ok(packages) = registry::all_active(s).await else {
        return false;
    };
    let patterns = packages
        .iter()
        .flat_map(|package| package.manifest.secret_regexes())
        .collect();
    crate::run_output::set_plugin_secret_patterns(patterns);
    true
}

/// Keeps the latest events for trying rules, and forgets what expired.
pub async fn tidy_hooks(s: &Service) -> Result<()> {
    let samples = s.plugins.samples.take();
    s.store
        .transaction(move |db| {
            db.save_hook_samples(&samples, now())?;
            db.prune_plugin_hooks(now())
        })
        .await
}

pub async fn maintain(s: Arc<Service>) {
    let mut active: HashMap<String, (String, CancellationToken, tokio::task::JoinHandle<()>)> =
        HashMap::new();
    let mut timer = tokio::time::interval(Duration::from_secs(2));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut patterns_loaded = false;
    loop {
        let _ = tidy_hooks(&s).await;
        s.plugins.files.expire();
        s.plugins.oauth_flows.expire();
        let changed = tokio::select! {
            () = s.shutdown.cancelled() => break,
            () = s.plugins.changed.notified() => true,
            _ = timer.tick() => false,
        };
        // Packages change with approvals and uninstalls, which notify.
        if changed {
            s.plugins.provider_sources_changed.notify_one();
        }
        if changed || !patterns_loaded {
            patterns_loaded = load_secret_patterns(&s).await;
        }
        let cache_generation = s.plugins.program_caches.generation();
        let Ok(values) = s.store.plugin_instances().await else {
            continue;
        };
        let mut wanted = HashMap::new();
        for connection in values.into_iter().filter(|connection| connection.enabled) {
            // A new revision or a different approved package restarts the worker.
            let package = registry::active(&s, &connection.plugin_id).await;
            let key = format!(
                "{}:{}",
                connection.revision,
                package
                    .as_ref()
                    .map_or("unavailable", |package| package.digest.as_str())
            );
            wanted.insert(connection.id.clone(), (key, connection, package));
        }
        s.plugins
            .program_caches
            .reconcile(cache_generation, |identity| {
                wanted
                    .get(&identity.connection)
                    .is_some_and(|(_, connection, package)| {
                        connection.revision == identity.revision
                            && package.as_ref().is_ok_and(|p| p.digest == identity.package)
                    })
            });
        let stale = active
            .iter()
            .filter(|(id, (key, _, _))| wanted.get(*id).is_none_or(|(wanted, _, _)| wanted != key))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in stale {
            if let Some((_, stop, task)) = active.remove(&id) {
                stop.cancel();
                let _ = task.await;
            }
        }
        for (id, (key, connection, package)) in wanted {
            if active.contains_key(&id) {
                continue;
            }
            let stop = s.shutdown.child_token();
            let task = tokio::spawn(run(s.clone(), connection, package, stop.clone()));
            active.insert(id, (key, stop, task));
        }
    }
    s.plugins.program_caches.clear();
    for (_, (_, stop, task)) in active {
        stop.cancel();
        let _ = task.await;
    }
}

async fn run(
    s: Arc<Service>,
    connection: Connection,
    package: Result<Package>,
    stop: CancellationToken,
) {
    let Ok(package) = package else {
        status(&s, &connection, PluginState::NeedsReview).await;
        return;
    };
    let mut retry = Duration::from_secs(5);
    loop {
        status(&s, &connection, PluginState::Connecting).await;
        let result = tokio::select! {
            () = stop.cancelled() => return,
            result = serve(&s, &connection, &package, &stop) => result,
        };
        if let Err(error) = result {
            if matches!(error.status, 401 | 403) {
                status_with(
                    &s,
                    &connection,
                    PluginState::NeedsReview,
                    Some(&error.message),
                )
                .await;
                return;
            }
            status(&s, &connection, PluginState::Disconnected).await;
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(retry) => {},
        }
        retry = (retry * 2).min(Duration::from_secs(60));
    }
}

async fn serve(
    s: &Service,
    connection: &Connection,
    package: &Package,
    stop: &CancellationToken,
) -> Result<()> {
    ensure_owner(s, connection).await?;
    if super::program_installation::needs_preparation(s, package) {
        super::program_installation::prepare(s, package).await?;
    }
    let mut session = s
        .plugins
        .host
        .start(&s.plugins.executable()?, &package.manifest, &package.source)
        .await
        .map_err(Error::bad_gateway)?;
    if let Err(error) = begin(s, connection, &mut session).await {
        session.stop().await;
        return Err(error);
    }
    // Packages with their own connection report its state; others are ready now.
    let transport = async {
        if package.manifest.permits_capability("socket") {
            super::socket::run(s, connection, package, stop).await
        } else if package.manifest.permits_capability("inbound") {
            stop.cancelled().await;
            Ok(())
        } else {
            status(s, connection, PluginState::Connected).await;
            stop.cancelled().await;
            Ok(())
        }
    };
    let events = async {
        let mut owner_check = tokio::time::Instant::now();
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = stop.cancelled() => return Ok(()),
                _ = timer.tick() => {},
            }
            if owner_check.elapsed() >= Duration::from_secs(30) {
                ensure_owner(s, connection).await?;
                owner_check = tokio::time::Instant::now();
            }
            pump(s, connection, &mut session).await?;
        }
    };
    let result = tokio::try_join!(transport, events).map(|_| ());
    session.stop().await;
    result
}

/// Sent once to every new worker so packages can prepare, e.g. schedule timers.
pub async fn begin(s: &Service, connection: &Connection, session: &mut Session) -> Result<()> {
    let event = json!({ "name": "start", "revision": connection.revision });
    dispatch(
        s,
        connection,
        session,
        &event,
        "start",
        json!({ "connectionId": connection.id, "settings": connection.settings }),
    )
    .await
    .map(|_| ())
    // Package start refusals remain retryable (502), unlike socket start's
    // explicit 403/needs_review policy. Preserve its existing diagnostic text.
    .map_err(|error| match error {
        InvocationError::Rejected(message) => Error::bad_gateway(format!("rejected: {message}")),
        InvocationError::Failed(message) => Error::bad_gateway(message),
    })
}

/// Delivers everything due for this connection once. Returns an error when the
/// worker must be replaced; individual handler failures are retried with backoff.
pub async fn pump(s: &Service, connection: &Connection, session: &mut Session) -> Result<()> {
    release_timers(s, connection).await?;
    let expected = connection.clone();
    let events = s
        .store
        .read(move |db| {
            connections::check_revision(db, &expected)?;
            db.plugin_events(&expected.id, now())
        })
        .await?;
    for mut event in events {
        let provider_event = matches!(event.name.as_str(), "provider-ready" | "provider-webhook");
        let revision_changed = event.revision != connection.revision;
        if revision_changed || (provider_event && event.payload["sourceId"].is_string()) {
            if !provider_event
                || !super::provider_webhooks::still_configured(s, connection, &event.payload)
                    .await?
            {
                let expected = connection.clone();
                s.store
                    .transaction(move |db| {
                        connections::check_revision(db, &expected)?;
                        if provider_event {
                            super::provider_webhooks::release_receipt(db, &event.payload)?;
                        }
                        db.remove_plugin_event(&event.id)
                    })
                    .await?;
                continue;
            }
            event.revision.clone_from(&connection.revision);
        }
        let name = event.name.clone();
        let gmail_watch_timer = name == "timer"
            && connection.plugin_id == "gmail"
            && matches!(
                event.payload["name"].as_str(),
                Some("renew-watch" | "reconcile-history" | "read-history")
            );
        if gmail_watch_timer && !super::provider_webhooks::owns_gmail_watch(s, connection).await? {
            remove_event(s, connection, &event.id).await?;
            continue;
        }
        let mut payload = event.payload.clone();
        if name == "provider-webhook" && connection.plugin_id == "github" && payload.is_object() {
            let instance = connection.id.clone();
            let listeners = s
                .store
                .read(move |db| db.listened_hook_names(&instance))
                .await?;
            payload["listeningHooks"] = json!(listeners);
        }
        let result = dispatch(
            s,
            connection,
            session,
            &serde_json::to_value(&event)?,
            &name,
            payload,
        )
        .await;
        match result {
            Ok(_) => remove_event(s, connection, &event.id).await?,
            Err(_) => {
                let webhook = provider_event;
                // The timer is already consumed. Keep watch work until it can persist
                // a successor or a configuration change invalidates this generation.
                if (webhook && now() - event.created_at > 86_400_000)
                    || (!webhook && !gmail_watch_timer && event.attempts + 1 >= ATTEMPTS)
                {
                    let expected = connection.clone();
                    s.store
                        .transaction(move |db| {
                            connections::check_revision(db, &expected)?;
                            if webhook {
                                super::provider_webhooks::release_receipt(db, &event.payload)?;
                            }
                            db.remove_plugin_event(&event.id)?;
                            db.audit(
                                "plugin.event.failed",
                                &json!({"connectionId":event.instance_id,"event":name}),
                            )
                        })
                        .await?;
                } else {
                    event.attempts = (event.attempts + 1).min(ATTEMPTS - 1);
                    let delay = if webhook || gmail_watch_timer {
                        5_000 * (1 << event.attempts)
                    } else {
                        5_000 * i64::from(event.attempts)
                    };
                    event.next_attempt_at = now() + delay;
                    let expected = connection.clone();
                    s.store
                        .transaction(move |db| {
                            connections::check_revision(db, &expected)?;
                            db.retry_plugin_event(&event)
                        })
                        .await?;
                }
            }
        }
        if !session.alive() {
            return Err(Error::bad_gateway("Plugin worker stopped."));
        }
    }
    for mut delivery in s.store.plugin_deliveries(&connection.id, now()).await? {
        if delivery.revision != connection.revision || now() - delivery.created_at > 86_400_000 {
            work::finish(s, &delivery, "failed").await?;
            continue;
        }
        // Connection-wide revocation still ends the session. A person revoked or a
        // conversation deleted affects only that delivery, not every other user.
        let expected = connection.clone();
        s.store
            .read(move |db| connections::authorize(db, &expected))
            .await?;
        let reply = match work::reply(s, connection, &delivery).await {
            Ok(reply) => reply,
            Err(error) if matches!(error.status, 403 | 404) => {
                work::finish(s, &delivery, "failed").await?;
                continue;
            }
            Err(error) => return Err(error),
        };
        let Some(reply) = reply else {
            follow(s, connection, session, &mut delivery).await?;
            if !session.alive() {
                return Err(Error::bad_gateway("Plugin worker stopped."));
            }
            continue;
        };
        let payload = json!({
            "deliveryId": delivery.id,
            "conversation": delivery.chat_id,
            "userId": delivery.user_id,
            "thread": delivery.thread,
            "text": reply.text,
            "status": reply.status,
            "files": reply.files,
            "reply": delivery.reply,
            "state": delivery.state,
        });
        // Uploads are limited to this reply's deliverables.
        let event =
            json!({ "name": "reply", "revision": connection.revision, "files": reply.files });
        let outcome = match reply.status {
            "completed" => "replied",
            "cancelled" => "stopped",
            _ => "failed",
        };
        match dispatch(s, connection, session, &event, "reply", payload).await {
            // A plugin asks to be called again later, e.g. after a platform rate limit.
            Ok(value) if value["retryAfter"].is_number() => {
                let seconds = value["retryAfter"]
                    .as_f64()
                    .unwrap_or(5.0)
                    .clamp(1.0, 300.0);
                delivery.next_attempt_at = now() + (seconds * 1000.0) as i64;
                delivery.state = value["state"].clone();
                s.store.save_plugin_delivery(delivery).await?;
                break;
            }
            Ok(_) => work::finish(s, &delivery, outcome).await?,
            Err(_) => {
                if retry_delivery(s, &mut delivery).await? {
                    work::finish(s, &delivery, "failed").await?;
                }
            }
        }
        if !session.alive() {
            return Err(Error::bad_gateway("Plugin worker stopped."));
        }
    }
    Ok(())
}

/// While the agent works: each new question once, and progress every eight seconds
/// (long enough for a platform's typing indicator to stay visible).
async fn follow(
    s: &Service,
    connection: &Connection,
    session: &mut Session,
    delivery: &mut Delivery,
) -> Result<()> {
    let mut changed = false;
    for question in work::questions(s, connection, delivery).await? {
        let question_id = text(&question, "id");
        let asked = delivery.asked.iter().any(|id| id == question_id);
        if asked
            || delivery
                .question_retry_at
                .get(question_id)
                .copied()
                .unwrap_or(0)
                > now()
        {
            continue;
        }
        let payload = json!({
            "deliveryId": delivery.id,
            "conversation": delivery.chat_id,
            "userId": delivery.user_id,
            "thread": delivery.thread,
            "question": question,
            "reply": delivery.reply,
        });
        let event = json!({ "name": "question", "revision": connection.revision });
        match dispatch(s, connection, session, &event, "question", payload).await {
            Ok(value) if !value["retryAfter"].is_number() => {
                s.store
                    .set(
                        &format!(
                            "plugin-question-seen:{}:{}",
                            connection.id,
                            text(&question, "id")
                        ),
                        json!(true),
                        Some(now() + 30 * 86_400_000),
                    )
                    .await?;
                delivery.asked.push(text(&question, "id").into());
            }
            result => {
                let seconds = result
                    .ok()
                    .and_then(|value| value["retryAfter"].as_f64())
                    .unwrap_or(5.0)
                    .clamp(1.0, 300.0);
                delivery.question_retry_at.insert(
                    text(&question, "id").into(),
                    now() + (seconds * 1000.0) as i64,
                );
            }
        }
        changed = true;
    }
    if now() - delivery.progress_at >= 8000
        && let Some(progress) = work::progress(s, connection, delivery).await?
    {
        let payload = json!({
            "deliveryId": delivery.id,
            "conversation": delivery.chat_id,
            "userId": delivery.user_id,
            "thread": delivery.thread,
            "state": progress["state"],
            "step": progress["step"],
            "reply": delivery.reply,
        });
        let event = json!({ "name": "progress", "revision": connection.revision });
        let _ = dispatch(s, connection, session, &event, "progress", payload).await;
        delivery.progress_at = now();
        changed = true;
    }
    if changed {
        s.store.save_plugin_delivery(delivery.clone()).await?;
    }
    Ok(())
}

async fn dispatch(
    s: &Service,
    connection: &Connection,
    session: &mut Session,
    event: &Value,
    name: &str,
    payload: Value,
) -> std::result::Result<Value, InvocationError> {
    let context = Context {
        management: None,
        connection: connection.clone(),
        manifest: session.manifest().clone(),
        package_digest: Some(session.digest().to_owned()),
        event: event.clone(),
        link: None,
        draft: None,
    };
    let context = &context;
    session
        .dispatch(name, payload, |method, args| async move {
            // Keep nested OAuth and host effects off the plugin pump polling stack.
            Box::pin(capabilities::call(s, context, &method, args)).await
        })
        .await
}

async fn remove_event(s: &Service, connection: &Connection, id: &str) -> Result<()> {
    let (connection, id) = (connection.clone(), id.to_owned());
    s.store
        .transaction(move |db| {
            connections::check_revision(db, &connection)?;
            db.remove_plugin_event(&id)
        })
        .await
}

async fn retry_delivery(s: &Service, delivery: &mut Delivery) -> Result<bool> {
    delivery.attempts += 1;
    if delivery.attempts >= ATTEMPTS {
        return Ok(true);
    }
    delivery.next_attempt_at = now() + 5000 * i64::from(delivery.attempts);
    s.store.save_plugin_delivery(delivery.clone()).await?;
    Ok(false)
}

/// Moves due timers into the event queue in one transaction.
async fn release_timers(s: &Service, connection: &Connection) -> Result<()> {
    let connection = connection.clone();
    s.store
        .transaction(move |db| {
            connections::check_revision(db, &connection)?;
            for timer in db.plugin_timers(&connection.id, now())? {
                db.remove_plugin_timer(&timer.id)?;
                if timer.revision == connection.revision {
                    work::enqueue(
                        db,
                        &connection,
                        "timer",
                        &json!({ "id": timer.id, "name": timer.name, "payload": timer.payload }),
                        None,
                    )?;
                }
            }
            Ok(())
        })
        .await
}
