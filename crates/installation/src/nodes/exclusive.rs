//! Durable, fair reservations. The controller alone confirms physical suspension.
use super::exclusive_state::Reservation;
use crate::{
    capabilities::plugin_packages::Authority,
    config::{id, now},
    error::{Error, Result},
    project_workspaces,
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::{text, uuid},
};
use cairn_contracts::{AcquireExclusiveInput, EventKind, ExclusiveReservation, ExclusiveState};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};

pub fn acquire_tool() -> Value {
    json!({
        "name": "acquire_exclusive",
        "description": "Reserve this execution node exclusively for this run and explicitly included active dependencies. Cairn suspends other Cairn workloads without restarting their commands, blocks new work and confirms acquisition only after the controller acknowledges suspension and the requested RAM headroom. Requires the installation owner's explicit node permission. Native reservations leave external host applications and GPU allocations unchanged; administrator enforcement is cooperative. Use for CPU-intensive local work; release before remote waiting. Requests queue fairly and expire automatically; existing commands, security leases and external services retain their own semantics. Repeating the same request does not extend its duration. Memory reclamation is capability-qualified and fails explicitly when unavailable.",
        "inputSchema": cairn_contracts::schema_for::<AcquireExclusiveInput>(cairn_contracts::Contract::Deserialize),
        "outputSchema": cairn_contracts::schema_for::<ExclusiveReservation>(cairn_contracts::Contract::Serialize),
    })
}

pub fn release_tool() -> Value {
    json!({
        "name": "release_exclusive",
        "description": "Release an exclusive reservation owned by this run. Repeated release is safe. Cairn resumes other tasks only after the controller confirms release; other suspension reasons and cancellations remain effective.",
        "inputSchema": cairn_contracts::schema_for::<cairn_contracts::ReleaseExclusiveInput>(cairn_contracts::Contract::Deserialize),
        "outputSchema": cairn_contracts::schema_for::<ExclusiveReservation>(cairn_contracts::Contract::Serialize),
    })
}

pub fn status_tool() -> Value {
    json!({
        "name": "exclusive_status",
        "description": "Read this run's current and recent exclusive reservations (up to 20), including queued acquisition, confirmed suspension and release. Never treats a queued or expired request as acquired.",
        "inputSchema": cairn_contracts::schema_for::<cairn_contracts::ListNodesInput>(cairn_contracts::Contract::Deserialize),
        "outputSchema": cairn_contracts::schema_for::<cairn_contracts::ExclusiveStatusOutput>(cairn_contracts::Contract::Serialize),
    })
}

pub fn renew_tool() -> Value {
    json!({
        "name": "renew_exclusive",
        "description": "Request an extension of this run's acquired reservation by 1 to 900 seconds from now, within a one-hour lifetime. The response keeps the previously confirmed expiry until the controller acknowledges renewal. Check exclusive_status before relying on an extension. Current permissions and execution identity are revalidated.",
        "inputSchema": cairn_contracts::schema_for::<cairn_contracts::RenewExclusiveInput>(cairn_contracts::Contract::Deserialize),
        "outputSchema": cairn_contracts::schema_for::<ExclusiveReservation>(cairn_contracts::Contract::Serialize),
    })
}

pub async fn renew(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    let input: cairn_contracts::RenewExclusiveInput = serde_json::from_value(input.clone())
        .map_err(|_| Error::bad("Provide a reservation ID and 1 to 900 seconds."))?;
    uuid(&input.reservation_id)?;
    if !(1..=900).contains(&input.duration_seconds) {
        return Err(Error::bad("Provide a reservation ID and 1 to 900 seconds."));
    }
    let bearer = bearer.to_owned();
    let record = s
        .store
        .transaction(move |db| {
            let run = project_workspaces::authorize_in(db, &bearer)?;
            let mut record = db
                .exclusive_reservation(&input.reservation_id)?
                .ok_or_else(|| Error::not_found("Reservation missing."))?;
            if record.owner_chat_id != run["chatId"] || !valid_record(db, &record)? {
                return Err(Error::forbidden("Reservation access was revoked."));
            }
            if record.state != ExclusiveState::Acquired
                || record.expires_at.is_none_or(|until| until <= now())
            {
                return Err(Error::conflict(
                    "Only a live acquired reservation can be renewed.",
                ));
            }
            let until = now() + input.duration_seconds as i64 * 1000;
            if until > record.acquisition_started_at.unwrap_or(0) + 3_600_000 {
                return Err(Error::bad(
                    "Exclusive reservations have a maximum lifetime of one hour.",
                ));
            }
            record.requested_expires_at = Some(until.max(record.expires_at.unwrap()));
            db.save_exclusive_reservation(&record)?;
            Ok(public(&record))
        })
        .await?;
    s.worker.notify();
    Ok(record)
}

fn authorize_run(db: &Db<'_>, run: &Value, node_id: &str) -> Result<String> {
    // The owner and every member must still be authorized when a queued
    // request advances, including after the controller acknowledges it.
    crate::delegation::authorize_run(db, run)?;
    let denied = || Error::forbidden("Exclusive node access is unavailable or was revoked.");
    let node = db.node_boundary(node_id)?.ok_or_else(denied)?;
    let agent_id = super::run_agent(run);
    let profile = db.agent(agent_id)?.ok_or_else(denied)?;
    let agent = serde_json::to_value(&profile)?;
    if run["status"] != RunStatus::Running
        || !run["cancelRequestedAt"].is_null()
        || node["revoked"] == true
        || !profile
            .settings
            .exclusive_nodes
            .iter()
            .any(|node| node == node_id)
        || !super::agent_allows(&agent, node_id)
        || !crate::service::covers(&agent, &run["snapshot"]["agent"])
    {
        return Err(denied());
    }
    let checkpoint = super::db_checkpoint(db, text(run, "chatId"))?;
    if checkpoint["nodeId"]
        .as_str()
        .unwrap_or(super::LOCAL_NODE_ID)
        != node_id
        || checkpoint["prepared"]["backend"]
            != if crate::native::policy::node_native(&node) {
                "native"
            } else {
                "firecracker"
            }
    {
        return Err(Error::conflict(
            "Exclusivity requires an active execution of this node's backend.",
        ));
    }
    let attempt = text(&checkpoint, "runnerId");
    uuid(attempt)?;
    Ok(attempt.into())
}

fn valid_record(db: &Db<'_>, record: &Reservation) -> Result<bool> {
    let Some(run) = db.run(&record.owner_chat_id)? else {
        return Ok(false);
    };
    if crate::waits::execution_id(&run).as_str() != record.message_id.as_deref() {
        return Ok(false);
    }
    let Ok(attempt) = authorize_run(db, &run, &record.node_id) else {
        return Ok(false);
    };
    if attempt != record.owner_attempt_id {
        return Ok(false);
    }
    for (chat_id, expected_attempt) in record
        .input
        .member_chat_ids
        .iter()
        .zip(&record.member_attempt_ids)
    {
        let Some(member) = db.run(&chat_id.to_string())? else {
            return Ok(false);
        };
        let Ok(attempt) = authorize_run(db, &member, &record.node_id) else {
            return Ok(false);
        };
        if attempt != *expected_attempt || super::run_agent(&member) != super::run_agent(&run) {
            return Ok(false);
        }
    }
    if let Some(chat) = db.conversation(text(&run, "chatId"))?
        && (chat.paused
            || chat.wakeup.is_some()
            || chat.lifecycle != cairn_contracts::ConversationLifecycle::Active
            || crate::chats::continuation::has_unhandled_input(db, &chat, &run)?)
    {
        return Ok(false);
    }
    Ok(true)
}

pub async fn acquire(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    let mut input: AcquireExclusiveInput = serde_json::from_value(input.clone())
        .map_err(|_| Error::bad("Invalid exclusive reservation request."))?;
    input.validate().map_err(Error::bad)?;
    input.reason = crate::run_output::redact(&input.reason, &[]);
    input.member_chat_ids.sort_by_key(ToString::to_string);
    let bearer = bearer.to_owned();
    let request = s
        .store
        .transaction(move |db| {
            let run = project_workspaces::authorize_in(db, &bearer)?;
            let checkpoint = super::db_checkpoint(db, text(&run, "chatId"))?;
            let node_id = checkpoint["nodeId"]
                .as_str()
                .unwrap_or(super::LOCAL_NODE_ID);
            let owner_attempt = authorize_run(db, &run, node_id)?;
            let node = db
                .node_boundary(node_id)?
                .ok_or_else(|| Error::not_found("Node missing."))?;
            if input.minimum_available_memory_mi_b
                > node["limits"]["memoryMiB"].as_u64().unwrap_or(0)
            {
                return Err(Error::bad(
                    "Requested headroom exceeds this node's shared RAM budget.",
                ));
            }
            let mut members = Vec::new();
            for member_id in &input.member_chat_ids {
                let member = db
                    .run(&member_id.to_string())?
                    .ok_or_else(|| Error::not_found("Dependency conversation missing."))?;
                if super::run_agent(&member) != super::run_agent(&run)
                    || member["chatId"] == run["chatId"]
                {
                    return Err(Error::forbidden(
                        "Dependencies must be distinct active conversations of the same authorized agent.",
                    ));
                }
                members.push(authorize_run(db, &member, node_id)?);
            }
            let requests = db.pending_exclusive_reservations()?;
            if let Some(existing) = requests
                .iter()
                .find(|record| record.owner_chat_id == run["chatId"])
            {
                if existing.input != input || existing.owner_attempt_id != owner_attempt {
                    return Err(Error::conflict(
                        "Release the current reservation before changing its scope.",
                    ));
                }
                return Ok(existing.clone());
            }
            let created = now();
            if requests
                .iter()
                .filter(|record| record.node_id == node_id)
                .count()
                >= 64
            {
                return Err(Error::too_many_requests(
                    "The exclusive reservation queue is full.",
                ));
            }
            let order = db.next_exclusive_order()?;
            let request = Reservation {
                id: id(),
                node_id: node_id.into(),
                owner_chat_id: text(&run, "chatId").into(),
                owner_attempt_id: owner_attempt,
                member_attempt_ids: members,
                message_id: crate::waits::execution_id(&run).as_str().map(str::to_owned),
                reason: input.reason.clone(),
                created_at: created,
                order,
                wait_until: created + input.acquisition_timeout_seconds as i64 * 1000,
                input,
                state: ExclusiveState::Queued,
                epoch: None,
                expires_at: None,
                requested_expires_at: None,
                acquisition_started_at: None,
                acquired_at: None,
                release_requested_at: None,
                paused_chat_ids: vec![],
                error: None,
            };
            db.save_exclusive_reservation(&request)?;
            db.event(
                text(&run, "chatId"),
                &EventKind::from_adapter("node.exclusive"),
                "Exclusive reservation queued.",
                Some(&public(&request)),
            )?;
            Ok(request)
        })
        .await?;
    s.worker.notify();
    let request_id = &request.id;
    let until = now() + request.input.wait_seconds as i64 * 1000;
    loop {
        let current = s
            .store
            .exclusive_reservation(request_id)
            .await?
            .ok_or_else(|| Error::not_found("Reservation missing."))?;
        if current.state == ExclusiveState::Acquired
            || current.state.terminal()
            || now() >= until
            || s.shutdown.is_cancelled()
        {
            return Ok(public(&current));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub async fn status(s: &Service, bearer: &str) -> Result<Value> {
    let run = project_workspaces::authorize(s, bearer).await?;
    let run_id = text(&run, "chatId").to_owned();
    s.store
        .read(move |db| {
            let requests = db.owned_exclusive_reservations(&run_id)?;
            Ok(serde_json::to_value(
                cairn_contracts::ExclusiveStatusOutput {
                    reservations: requests.iter().map(public_view).collect(),
                },
            )?)
        })
        .await
}

pub async fn release(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    let input: cairn_contracts::ReleaseExclusiveInput = serde_json::from_value(input.clone())
        .map_err(|_| Error::bad("Provide a reservation ID."))?;
    let bearer = bearer.to_owned();
    let requested = input.reservation_id.clone();
    let read_bearer = bearer.clone();
    let run = s
        .store
        .read(move |db| project_workspaces::authorize_in(db, &read_bearer))
        .await?;
    release_authorized(s, &requested, Some(text(&run, "chatId")), move |db| {
        project_workspaces::authorize_in(db, &bearer)?;
        Ok(())
    })
    .await
}

pub async fn release_owned(s: &Service, request_id: &str, owner: Option<&str>) -> Result<Value> {
    release_authorized(s, request_id, owner, |_| Ok(())).await
}

pub(crate) async fn release_authorized(
    s: &Service,
    request_id: &str,
    owner: Option<&str>,
    authorize: impl FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
) -> Result<Value> {
    uuid(request_id)?;
    let request_id = request_id.to_owned();
    let owner = owner.map(str::to_owned);
    let record = s
        .store
        .transaction(move |db| {
            authorize(db)?;
            let mut record = db
                .exclusive_reservation(&request_id)?
                .ok_or_else(|| Error::not_found("Reservation missing."))?;
            if owner
                .as_ref()
                .is_some_and(|owner| record.owner_chat_id != *owner)
            {
                return Err(Error::forbidden(
                    "Only the reservation's owner can release it.",
                ));
            }
            if !record.state.terminal() {
                record.state = if record.epoch.is_none() {
                    ExclusiveState::Released
                } else {
                    ExclusiveState::Releasing
                };
                record.release_requested_at = Some(now());
                db.save_exclusive_reservation(&record)?;
            }
            Ok(public(&record))
        })
        .await?;
    s.worker.notify();
    Ok(record)
}

pub fn public_view(record: &Reservation) -> ExclusiveReservation {
    let state = if record.state == ExclusiveState::Acquired
        && record.expires_at.is_some_and(|until| until <= now())
    {
        ExclusiveState::Releasing
    } else {
        record.state
    };
    ExclusiveReservation {
        id: record.id.clone(),
        node_id: record.node_id.clone(),
        owner_chat_id: record.owner_chat_id.clone(),
        reason: record.reason.clone(),
        state,
        created_at: record.created_at,
        expires_at: record.expires_at,
        renewal_pending: state == ExclusiveState::Acquired
            && record
                .requested_expires_at
                .is_some_and(|until| Some(until) > record.expires_at),
        wait_until: record.wait_until,
        paused_chat_ids: record.paused_chat_ids.clone(),
        minimum_available_memory_mi_b: record.input.minimum_available_memory_mi_b,
        error: record.error.clone(),
    }
}

pub fn public(record: &Reservation) -> Value {
    serde_json::to_value(public_view(record)).expect("serializable exclusive reservation")
}

async fn controller(s: &Service, node: &str, action: &str, body: Option<&Value>) -> Result<Value> {
    let url = format!("{}/exclusive{action}", super::controller_url(s, node));
    let request = body.map_or_else(|| s.http.get(&url), |body| s.http.post(&url).json(body));
    let timeout = if body.is_some() { 150 } else { 5 };
    let response = request
        .bearer_auth(super::runner_secret(s).await?)
        .timeout(Duration::from_secs(timeout))
        .send()
        .await
        .map_err(|_| {
            Error::unavailable(
                "Exclusive reservation acknowledgement is unavailable; Cairn will reconcile it.",
            )
        })?;
    if !response.status().is_success() {
        return Err(Error::new(
            response.status().as_u16(),
            "The controller did not confirm the exclusive reservation.",
        ));
    }
    response
        .json()
        .await
        .map_err(|_| Error::unavailable("Invalid exclusive reservation acknowledgement."))
}

// Plugin resource ancestry needs the plugin host. Resolve it outside the write
// transaction and bind the resulting proofs to the execution and grant revisions.
async fn delegated_proofs(s: &Service, chats: Vec<String>) -> Result<Vec<Authority>> {
    let delegated = s
        .store
        .read(move |db| {
            let mut runs = Vec::new();
            for chat in chats {
                if db.lineage(&chat)?.is_some() {
                    runs.push(crate::error::required(
                        db.run(&chat)?,
                        "Reservation participant missing.",
                    )?);
                }
            }
            Ok(runs)
        })
        .await?;
    let mut proofs = Vec::new();
    for run in delegated {
        proofs.push(
            crate::delegation::authorize_async_with(s, &run, Authority::for_execution(&run))
                .await?,
        );
    }
    Ok(proofs)
}

fn acknowledged_expiry(confirmed: &Value, id: &str, epoch: Option<u64>) -> Option<i64> {
    if confirmed["id"] != id
        || epoch.is_none()
        || confirmed["epoch"].as_u64() != epoch
        || confirmed["state"] != "acquired"
    {
        return None;
    }
    confirmed["expiresAt"].as_i64()
}

async fn reservation_proofs(
    s: &Service,
    record: &Reservation,
    deadline: i64,
) -> Result<Vec<Authority>> {
    if record.state == ExclusiveState::Releasing {
        return Ok(Vec::new());
    }
    let chats = std::iter::once(record.owner_chat_id.clone())
        .chain(record.input.member_chat_ids.iter().map(ToString::to_string))
        .collect();
    let remaining = deadline.saturating_sub(now()).clamp(0, 40_000);
    tokio::time::timeout(
        Duration::from_millis(remaining as u64),
        delegated_proofs(s, chats),
    )
    .await
    .map_err(|_| Error::unavailable("Reservation authorization timed out."))?
}

fn covered(db: &Db<'_>, proofs: &Result<Vec<Authority>>) -> bool {
    proofs
        .as_ref()
        .is_ok_and(|list| list.iter().all(|proof| proof.authorize(db).is_ok()))
}

async fn reconcile_node(s: &Service, node_id: &str) -> Result<()> {
    let observed = controller(s, node_id, "", None).await?;
    let highest_epoch = observed["highestEpoch"].as_u64().unwrap_or(0);
    let remote = &observed["reservation"];
    if remote.is_object()
        && s.store
            .exclusive_reservation(text(remote, "id"))
            .await?
            .is_none()
    {
        // Restoring a manager backup must not orphan a newer controller reservation.
        controller(
            s,
            node_id,
            "/release",
            Some(&json!({ "id": remote["id"], "epoch": remote["epoch"] })),
        )
        .await?;
    }
    let node = node_id.to_owned();
    let pending = s
        .store
        .transaction(move |db| {
            let requests = db.pending_exclusive_reservations()?;
            let mut chosen: Option<Reservation> = None;
            for mut record in requests.into_iter().filter(|record| record.node_id == node) {
                let valid = valid_record(db, &record)?;
                let queued_expired =
                    record.state == ExclusiveState::Queued && now() > record.wait_until;
                if record.state == ExclusiveState::Queued && (!valid || queued_expired) {
                    record.state = ExclusiveState::Expired;
                    db.save_exclusive_reservation(&record)?;
                    continue;
                }
                if record.state != ExclusiveState::Queued {
                    if !valid || record.expires_at.is_some_and(|until| now() >= until) {
                        record.state = ExclusiveState::Releasing;
                        db.save_exclusive_reservation(&record)?;
                    }
                    if chosen
                        .as_ref()
                        .is_none_or(|chosen| chosen.state == ExclusiveState::Queued)
                    {
                        chosen = Some(record);
                    }
                    // Expire every queued waiter even while a holder still owns
                    // this node; a timed-out caller can submit a fresh request.
                    continue;
                }
                if chosen.is_none() {
                    chosen = Some(record);
                }
            }
            Ok(chosen)
        })
        .await?;
    let Some(candidate) = pending else {
        return Ok(());
    };
    let deadline = candidate.expires_at.unwrap_or(candidate.wait_until);
    let proofs = reservation_proofs(s, &candidate, deadline).await;
    let pending = s
        .store
        .transaction(move |db| {
            let Some(mut record) = db.exclusive_reservation(&candidate.id)? else {
                return Ok(None);
            };
            if record.state != candidate.state || record.epoch != candidate.epoch {
                return Ok(None);
            }
            if record.state == ExclusiveState::Releasing {
                return Ok(Some(record));
            }
            if now() >= record.expires_at.unwrap_or(record.wait_until)
                || !covered(db, &proofs)
                || !valid_record(db, &record)?
            {
                if record.state == ExclusiveState::Queued {
                    record.state = ExclusiveState::Expired;
                    db.save_exclusive_reservation(&record)?;
                    return Ok(None);
                }
                record.state = ExclusiveState::Releasing;
                db.save_exclusive_reservation(&record)?;
            }
            if record.state == ExclusiveState::Queued {
                record.epoch = Some(db.next_exclusive_epoch(highest_epoch)?);
                record.expires_at = Some(now() + record.input.duration_seconds as i64 * 1000);
                record.acquisition_started_at = Some(now());
                record.state = ExclusiveState::Acquiring;
                db.save_exclusive_reservation(&record)?;
            }
            Ok(Some(record))
        })
        .await?;
    let Some(record) = pending else { return Ok(()) };
    let request_id = &record.id;
    let releasing = record.state == ExclusiveState::Releasing;
    let response = if releasing {
        controller(
            s,
            node_id,
            "/release",
            Some(&json!({ "id": record.id, "epoch": record.epoch })),
        )
        .await?
    } else {
        let acquisition = controller(
            s,
            node_id,
            "/acquire",
            Some(&json!({
                "id": record.id,
                "epoch": record.epoch,
                "ownerAttemptId": record.owner_attempt_id,
                "memberAttemptIds": record.member_attempt_ids,
                "expiresAt": record.requested_expires_at.or(record.expires_at),
                "remainingMs": (record.requested_expires_at.or(record.expires_at).unwrap_or(0) - now()).max(0),
                "reason": record.reason,
                "minimumAvailableMemoryMiB": record.input.minimum_available_memory_mi_b,
            })),
        )
        .await;
        match acquisition {
            Ok(response) => response,
            Err(error) => {
                // Fence delayed acquisition before clearing the manager's admission barrier.
                let released = controller(
                    s,
                    node_id,
                    "/release",
                    Some(&json!({ "id": record.id, "epoch": record.epoch })),
                )
                .await?;
                if !released["reservation"].is_null() {
                    return Err(error);
                }
                let request_id = request_id.to_owned();
                s.store
                    .transaction(move |db| {
                        let Some(mut current) = db.exclusive_reservation(&request_id)? else {
                            return Ok(());
                        };
                        current.state = ExclusiveState::Failed;
                        current.error = Some(error.message);
                        db.save_exclusive_reservation(&current)?;
                        clear_suspensions(db, &current)?;

                        Ok(())
                    })
                    .await?;
                return Ok(());
            }
        }
    };
    // Only the matching controller acknowledgement can extend the budget for
    // this lookup. A requested renewal alone never grants additional time.
    let expiry = acknowledged_expiry(&response["reservation"], request_id, record.epoch);
    let proofs = match expiry {
        Some(until) if !releasing => reservation_proofs(s, &record, until).await,
        _ => Ok(Vec::new()),
    };
    let request_id = request_id.to_owned();
    s.store
        .transaction(move |db| {
            let Some(mut current) = db.exclusive_reservation(&request_id)? else {
                return Ok(());
            };
            if current.epoch != record.epoch || current.state.terminal() {
                return Ok(());
            }
            let previous = current.clone();
            let confirmed = &response["reservation"];
            if releasing && confirmed.is_null() {
                current.state = ExclusiveState::Released;
            } else if !releasing && let Some(until) = expiry {
                current.state = if current.state != ExclusiveState::Releasing
                    && until > now()
                    && covered(db, &proofs)
                    && valid_record(db, &current)?
                {
                    ExclusiveState::Acquired
                } else {
                    ExclusiveState::Releasing
                };
                if current.acquired_at.is_none() {
                    current.acquired_at = Some(now());
                }
                current.expires_at = Some(until);
                let attempts: HashSet<&str> = confirmed["pausedAttemptIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                suspend(db, &mut current, &attempts)?;
            }
            if !releasing && expiry.is_none() {
                current.state = ExclusiveState::Releasing;
            }
            if current.state.terminal() {
                clear_suspensions(db, &current)?;
            }
            if current != previous {
                db.save_exclusive_reservation(&current)?;
            }
            Ok(())
        })
        .await
}

pub async fn maintain(s: Arc<Service>) {
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            _ = interval.tick() => {},
        }
        let Ok(nodes) = s
            .store
            .read(|db| {
                let requests = db.pending_exclusive_reservations()?;
                let mut nodes: HashSet<String> = requests
                    .iter()
                    .map(|record| record.node_id.clone())
                    .collect();
                // A restored backup may predate every manager request while the
                // controller still holds a reservation. Inspect reachable controllers
                // even when the restored request queue is completely empty.
                nodes.extend(
                    db.nodes_boundary()?
                        .iter()
                        .filter(|node| {
                            node["revoked"] != true
                                && (node["id"] == super::LOCAL_NODE_ID
                                    || super::seen_within(node, 30_000))
                        })
                        .map(|node| text(node, "id").to_owned()),
                );
                Ok(nodes)
            })
            .await
        else {
            continue;
        };
        stream::iter(nodes).map(|node| {
            let s = s.clone();
            async move {
            if let Err(error) = reconcile_node(&s, &node).await {
                tracing::warn!(node_id = %node, message = %error.message, "Exclusive reservation reconciliation will retry");
            }
            }
        }).buffer_unordered(4).collect::<Vec<_>>().await;
    }
}

/// Record the conversations whose work the controller paused in `attempts`. A
/// finished turn has only its idle environment there, and that one is closing.
fn suspend(db: &Db<'_>, record: &mut Reservation, attempts: &HashSet<&str>) -> Result<()> {
    let mut paused = Vec::new();
    for attempt in db.attempts()? {
        if attempts.contains(attempt.id.as_str())
            && super::is_active_attempt(&attempt)
            && !crate::worker::idle::rests_in(db, &attempt.run_id, &attempt.id)?
        {
            paused.push(attempt.run_id.clone());
        }
    }
    // The controller keeps the attempts it paused until the release, also once
    // they ended. The next turn of such a conversation is not suspended.
    let previous = std::mem::replace(&mut record.paused_chat_ids, paused);
    let ended = previous
        .iter()
        .filter(|run| !record.paused_chat_ids.contains(run));
    clear_suspended(db, record, ended)?;
    for run in &record.paused_chat_ids {
        if let Some(run_record) = db.run(run.as_str())?
            && run_record["suspendedByExclusive"] != public(record)
        {
            db.update_run_placement(
                run.as_str(),
                crate::nodes::run_placement::PlacementChanges {
                    suspended_by_exclusive: Some(Some(public_view(record))),
                    ..Default::default()
                },
            )?;
        }
    }
    Ok(())
}

fn clear_suspensions(db: &Db<'_>, record: &Reservation) -> Result<()> {
    clear_suspended(db, record, record.paused_chat_ids.iter())
}

fn clear_suspended<'a>(
    db: &Db<'_>,
    record: &Reservation,
    runs: impl Iterator<Item = &'a String>,
) -> Result<()> {
    for run_id in runs {
        if let Some(run) = db.run(run_id)?
            && run["suspendedByExclusive"]["id"] == record.id
        {
            db.update_run_placement(
                run_id,
                crate::nodes::run_placement::PlacementChanges {
                    suspended_by_exclusive: Some(None),
                    ..Default::default()
                },
            )?;
        }
    }
    Ok(())
}

/// Persist release intent with the wait itself; no cancellation can restore exclusivity.
pub(crate) fn release_before_wait(db: &Db<'_>, run_id: &str) -> Result<()> {
    for mut record in db
        .pending_exclusive_reservations()?
        .into_iter()
        .filter(|record| record.owner_chat_id == run_id)
    {
        record.state = if record.epoch.is_none() {
            ExclusiveState::Released
        } else {
            ExclusiveState::Releasing
        };
        db.save_exclusive_reservation(&record)?;
    }
    Ok(())
}

pub async fn administrative_pause_ms(s: &Service, run: &str, attempt: &str) -> Result<u64> {
    let node = super::transport::url(s, run).await?;
    administrative_pause_at(s, &node, attempt).await
}

pub(crate) async fn administrative_pause_for_node(
    s: &Service,
    node: Option<&str>,
    attempt: &str,
) -> Result<u64> {
    let node = super::transport::url_for_node(s, node);
    administrative_pause_at(s, &node, attempt).await
}

async fn administrative_pause_at(s: &Service, node: &str, attempt: &str) -> Result<u64> {
    let response = s
        .http
        .get(format!("{node}/runs/{attempt}/administrative-pause"))
        .bearer_auth(super::runner_secret(s).await?)
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|_| Error::unavailable("Execution suspension accounting unavailable."))?;
    if !response.status().is_success() {
        return Err(Error::unavailable(
            "Execution suspension accounting unavailable.",
        ));
    }
    let value: Value = response.json().await.map_err(Error::internal)?;
    value["administrativePausedMs"]
        .as_u64()
        .ok_or_else(|| Error::unavailable("Invalid execution suspension accounting."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_grant_fixture::{Fixture, contribution};
    use std::sync::atomic::Ordering;

    #[test]
    fn release_stops_reporting_an_unconfirmed_renewal() {
        let expires_at = now() + 60_000;
        let mut record: Reservation = serde_json::from_value(json!({
            "id": id(), "nodeId": id(), "ownerChatId": id(), "ownerAttemptId": id(),
            "memberAttemptIds": [], "reason": "Benchmark",
            "input": { "reason": "Benchmark", "durationSeconds": 60, "waitSeconds": 60 },
            "createdAt": now(), "order": 1, "waitUntil": expires_at,
            "state": "acquired", "expiresAt": expires_at, "requestedExpiresAt": expires_at + 60_000,
        }))
        .unwrap();
        assert!(public_view(&record).renewal_pending);
        for state in [ExclusiveState::Releasing, ExclusiveState::Released] {
            record.state = state;
            let view = public_view(&record);
            assert!(!view.renewal_pending);
            assert_eq!(view.expires_at, Some(expires_at));
        }
    }

    #[test]
    fn only_a_matching_acquisition_acknowledgement_extends_the_proof_deadline() {
        let renewed = now() + 300_000;
        let mut ack = json!({
            "id": "reservation", "epoch": 5, "state": "acquired", "expiresAt": renewed,
        });
        assert_eq!(
            acknowledged_expiry(&ack, "reservation", Some(5)),
            Some(renewed)
        );
        assert_eq!(acknowledged_expiry(&ack, "other", Some(5)), None);
        assert_eq!(acknowledged_expiry(&ack, "reservation", Some(4)), None);
        ack["state"] = "acquiring".into();
        assert_eq!(acknowledged_expiry(&ack, "reservation", Some(5)), None);
    }

    #[tokio::test]
    async fn reservation_checks_live_resource_ancestry_and_fences_changed_grants() {
        let (f, bearer) = Fixture::delegated_manager().await;
        let child =
            f.s.store
                .read(move |db| project_workspaces::authorize_in(db, &bearer))
                .await
                .unwrap();
        let participants = vec![f.run.clone(), text(&child, "chatId").to_owned()];
        let proofs = delegated_proofs(&f.s, participants.clone()).await;
        assert_eq!(proofs.as_ref().unwrap().len(), 1);
        f.moved_parent.store(true, Ordering::SeqCst);
        assert!(delegated_proofs(&f.s, participants.clone()).await.is_err());
        f.moved_parent.store(false, Ordering::SeqCst);
        f.set(json!([contribution(
            "tool",
            "grant_probe_post",
            json!([{ "resourceType": "channel", "id": "general" }])
        )]))
        .await;
        assert!(
            !f.s.store
                .read(move |db| Ok(covered(db, &proofs)))
                .await
                .unwrap()
        );
        assert!(delegated_proofs(&f.s, participants).await.is_err());
    }

    /// The controller pauses every other environment, and names each of them
    /// until the release. Only a conversation with work there is suspended.
    #[tokio::test]
    async fn only_paused_work_marks_its_conversation_as_suspended() {
        use crate::{
            attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture,
            run_fixture::DbRunFixture,
        };

        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::config::Config::for_test(root.path()))
            .await
            .unwrap();
        s.store
            .transaction(|db| {
                let node = id();
                db.put_node_fixture(&json!({ "id": node, "slots": 4 }))?;
                // The marker of an idle environment names its attempt, and the
                // one of an environment that took a message names the message.
                let [working, resting, queued, resumed] = [(); 4].map(|()| (id(), id()));
                for (status, (run, attempt), marker) in [
                    ("running", &working, Value::Null),
                    ("succeeded", &resting, json!({ "attempt": resting.1 })),
                    ("queued", &queued, json!({ "attempt": queued.1 })),
                    ("running", &resumed, json!({ "message": id() })),
                ] {
                    db.add_run_fixture(&json!({ "chatId": run, "status": status }))?;
                    db.put_attempt_fixture(&json!({
                        "id": attempt, "runId": run, "nodeId": node,
                    }))?;
                    if !marker.is_null() {
                        db.set(&format!("idle-environment:{run}"), &marker, None)?;
                    }
                }
                let mut record: Reservation = serde_json::from_value(json!({
                    "id": id(), "nodeId": node, "ownerChatId": id(), "ownerAttemptId": id(),
                    "memberAttemptIds": [], "reason": "Benchmark",
                    "input": { "reason": "Benchmark", "durationSeconds": 60, "waitSeconds": 60 },
                    "createdAt": now(), "order": 1, "waitUntil": now() + 60_000,
                    "state": "acquired",
                }))?;
                let all = [&working, &resting, &queued, &resumed];
                let paused = all.iter().map(|(_, attempt)| attempt.as_str()).collect();
                let suspended = |record: &Reservation| -> Result<Vec<String>> {
                    let mut marked = Vec::new();
                    for (run, _) in all {
                        let run = db.run(run)?.unwrap();
                        if run["suspendedByExclusive"]["id"] == record.id {
                            marked.push(text(&run, "chatId").to_owned());
                        }
                    }
                    Ok(marked)
                };
                suspend(db, &mut record, &paused)?;
                let expected = HashSet::from([working.0.clone(), resumed.0.clone()]);
                assert_eq!(
                    suspended(&record)?.into_iter().collect::<HashSet<_>>(),
                    expected
                );
                assert_eq!(
                    record
                        .paused_chat_ids
                        .iter()
                        .cloned()
                        .collect::<HashSet<_>>(),
                    expected
                );

                // These environments ended, and their conversations run elsewhere.
                for (run, attempt) in [&queued, &resumed] {
                    db.put_attempt_fixture(&json!({
                        "id": attempt, "runId": run, "nodeId": node, "released": true,
                    }))?;
                    db.set(&format!("idle-environment:{run}"), &Value::Null, None)?;
                }
                suspend(db, &mut record, &paused)?;
                assert_eq!(suspended(&record)?, [working.0.as_str()]);
                assert_eq!(record.paused_chat_ids, [working.0.as_str()]);

                clear_suspensions(db, &record)?;
                assert!(suspended(&record)?.is_empty());
                Ok(())
            })
            .await
            .unwrap();
        s.shutdown.cancel();
    }
}
