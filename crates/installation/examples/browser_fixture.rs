//! Test-only stdin/stdout bridge to the native fixture APIs. Never shipped in the image.
use cairn_contracts::EventKind;

#[path = "../tests/common/node_fixture.rs"]
mod node_fixture;

use node_fixture::DbNodeFixture;
use run_fixture::DbRunFixture;

#[path = "../tests/common/agent_fixture.rs"]
mod agent_fixture;

use agent_fixture::AgentFixture;
use cairn_installation::{
    config::Config,
    error::{Error, Result},
    service::Service,
    store::{Db, Store},
    validation::text,
    vault::Vault,
};
use serde_json::{Value, json};
use std::io::Read;

#[path = "browser_fixture/store_migration.rs"]
mod store_migration;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let request: Value = serde_json::from_str(&input)?;
    let operation = text(&request, "operation");
    if operation == "upgradeStoreCopy" {
        let directory = request["args"][0]
            .as_str()
            .ok_or_else(|| Error::bad("Expected a private offline copy directory."))?;
        let result = store_migration::upgrade_copy(std::path::Path::new(directory))?;
        println!("{}", json!({ "result": result }));
        return Ok(());
    }
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(std::io::stderr)
        .init();
    let config: Config = serde_json::from_value(request["config"].clone())?;
    let args = request["args"]
        .as_array()
        .ok_or_else(|| Error::bad("Expected args"))?
        .clone();
    let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Null);
    let string = |index: usize| args.get(index).and_then(Value::as_str).unwrap_or("");
    let result = match operation {
        "agent" | "project" | "skill" | "detail" | "queueChat" => {
            let service = initialize(async || Service::new(config.clone()).await).await?;
            match operation {
                "agent" => service.agent_fixture(arg(0), None).await?,
                "project" => {
                    let settings = serde_json::from_value(arg(0))?;
                    let project = service
                        .create_project(
                            cairn_contracts::CreateProjectInput {
                                creation_id: None,
                                settings,
                            },
                            None,
                            |_| Ok(()),
                        )
                        .await?;
                    serde_json::to_value(project)?
                }
                "queueChat" => {
                    let mut chat = service.chat_create(arg(0)).await?;
                    chat["title"] = arg(1);
                    let chat = service.store.save_conversation_boundary(chat).await?;
                    let chat_id = text(&chat, "id");
                    service
                        .chat_send(
                            chat_id,
                            json!({
                                "id": cairn_installation::config::id(),
                                "text": string(2),
                            }),
                        )
                        .await?;
                    service.conversation_boundary(chat_id).await?
                }
                "skill" => service.skills.save(string(0), string(1), None).await?,
                _ => service.chat_detail(string(0)).await?,
            }
        }
        "seedPausedWait" => {
            let chat_id = string(0).to_owned();
            let title = string(1).to_owned();
            let wakeup: cairn_contracts::ChatWakeup = serde_json::from_value(arg(2))?;

            // Use one native writer transaction. The scheduler must see the pause,
            // accepted resume and stopped turn together, even under contention.
            let store = Store::open(&config.data_dir)?;
            store
                .transaction(move |db| seed_paused_wait(db, &chat_id, &title, &wakeup))
                .await?;
            Value::Null
        }
        "vault" => {
            let store = initialize(async || Store::open(&config.data_dir)).await?;
            Vault::new(store, &config.data_dir)?
                .set(string(0), &arg(1))
                .await?;
            Value::Null
        }
        _ => {
            // The server owns schema initialization. Opening the native Store here
            // would rerun migrations while its worker writes to the same database.
            let mut connection = rusqlite::Connection::open_with_flags(
                config.data_dir.join("manager.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            )?;
            connection.busy_timeout(std::time::Duration::from_secs(5))?;
            connection.execute_batch("PRAGMA foreign_keys=ON;")?;
            // Reading a run needs a consistent snapshot, not the writer lock.
            // Writes still acquire their lock before reading mutable state.
            let behavior = if operation == "run" {
                rusqlite::TransactionBehavior::Deferred
            } else {
                rusqlite::TransactionBehavior::Immediate
            };
            let transaction = connection.transaction_with_behavior(behavior)?;
            let db = Db(&transaction);
            let result = match operation {
                "emitHook" => {
                    let instance = db
                        .plugin_instance(string(0))?
                        .ok_or_else(|| Error::bad("Fixture instance not found."))?;
                    let package = db.plugin_package(&instance.plugin_id)?;
                    let digest = package
                        .active
                        .as_ref()
                        .and_then(|version| package.approvals.get(version))
                        .ok_or_else(|| Error::bad("Fixture hook needs an approved package."))?;
                    let payload = arg(2);
                    let encoded = payload.to_string();
                    if !payload.is_object() || encoded.len() > 262_144 {
                        return Err(Error::bad("Fixture hook payload is invalid."));
                    }
                    let pending: i64 = db.0.query_row(
                        "SELECT count(*) FROM plugin_hook_events WHERE instance_id=?",
                        [&instance.id],
                        |row| row.get(0),
                    )?;
                    if pending >= 50 {
                        return Err(Error::bad("Fixture transport queue is full."));
                    }
                    let external = string(3);
                    if external.is_empty() || external.len() > 200 {
                        return Err(Error::bad("Fixture event identity is invalid."));
                    }
                    let now = cairn_installation::config::now();
                    let accepted = db.0.execute(
                        "INSERT OR IGNORE INTO plugin_hook_receipts(instance_id,external_id,expires_at) VALUES(?1,?2,?3)",
                        rusqlite::params![instance.id, external, now + 30 * 86_400_000],
                    )?;
                    if accepted > 0 {
                        db.0.execute(
                            "INSERT INTO plugin_hook_events(id,instance_id,revision,package_digest,external_id,name,payload,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                            rusqlite::params![
                                cairn_installation::config::id(), instance.id, instance.revision,
                                digest, external, string(1), encoded, now,
                            ],
                        )?;
                        // The latest events are also kept to try rules.
                        db.0.execute(
                            "INSERT INTO plugin_hook_samples VALUES(?1,?2,?3,?4,?5,?6)",
                            rusqlite::params![
                                instance.id,
                                instance.revision,
                                external,
                                string(1),
                                encoded,
                                now
                            ],
                        )?;
                    }
                    json!({ "accepted": accepted > 0 })
                }

                "accountFixture" => serde_json::to_value(db.coding_account(string(0))?)?,
                "saveAccountFixture" => {
                    db.save_coding_account(&serde_json::from_value(arg(0))?)?;
                    arg(0)
                }

                "get" if string(0) == "agents" => {
                    db.agent_snapshot(string(1))?.unwrap_or(Value::Null)
                }
                "get" if string(0) == "nodes" => {
                    db.node_boundary(string(1))?.unwrap_or(Value::Null)
                }
                "get" if string(0) == "chats" => {
                    db.conversation_boundary(string(1))?.unwrap_or(Value::Null)
                }
                "get" => db.get(string(0), string(1))?.unwrap_or(Value::Null),
                "list" if string(0) == "agents" => db.agent_snapshots()?.into(),
                "list" if string(0) == "nodes" => db.nodes_boundary()?.into(),
                "list" if string(0) == "chats" => db.conversations_boundary()?.into(),
                "list" => db.list(string(0))?.into(),
                "projects" => serde_json::to_value(db.projects()?)?,
                "put" if string(0) == "agents" => {
                    serde_json::to_value(db.save_agent(&serde_json::from_value(arg(1))?)?)?
                }
                "put" if string(0) == "nodes" => db.put_node_fixture(&arg(1))?,
                "put" if string(0) == "chats" => {
                    let input = arg(1);
                    let current = db.conversation(text(&input, "id"))?;
                    let mut value = current
                        .as_ref()
                        .map(serde_json::to_value)
                        .transpose()?
                        .unwrap_or_else(|| json!({}));
                    cairn_installation::store::merge(&mut value, &input);
                    let mut chat: cairn_installation::chats::Conversation =
                        serde_json::from_value(value)?;
                    if let Some(current) = current {
                        chat.revision = current.revision;
                    }
                    serde_json::to_value(db.save_conversation(&chat)?)?
                }
                "put" => db.put(string(0), &arg(1))?,
                "run" => db.run(string(0))?.unwrap_or(Value::Null),
                "runs" => db
                    .conversations()?
                    .into_iter()
                    .filter_map(|chat| db.run(&chat.id).transpose())
                    .collect::<cairn_installation::error::Result<Vec<_>>>()?
                    .into(),
                "seedConversations" => {
                    let count = args[0].as_u64().unwrap_or_default().min(10000);
                    let now = cairn_installation::config::now();
                    for i in 0..count {
                        let time = now - (i as i64 + 1) * 60000;
                        db.save_conversation_boundary(&json!({
                            "id": cairn_installation::config::id(),
                            "agentId": cairn_installation::config::MAIN_AGENT_ID,
                            "title": format!("Performance fixture {i:05}"),
                            "createdAt": time,
                            "updatedAt": time,
                        }))?;
                    }
                    Value::Null
                }
                "chatRun" => {
                    let chat_id = string(0);
                    let chat = db
                        .conversation(chat_id)?
                        .ok_or_else(|| Error::bad("Fixture conversation not found."))?;
                    let agent = db
                        .agent_snapshot(&chat.agent_id)?
                        .ok_or_else(|| Error::bad("Fixture agent not found."))?;
                    let time = cairn_installation::config::now();
                    db.add_run_fixture(&json!({
                        "chatId": chat_id,
                        "status": "succeeded",
                        "createdAt": time,
                        "finishedAt": time,
                        "snapshot": { "agent": agent, "task": { "name": string(1) }, "project": null }
                    }))?
                }
                "addRun" => db.add_run_fixture(&arg(0))?,
                "updateRun" => run_fixture::change_run_fixture(&db, string(0), &arg(1))?,
                "deferNativeCleanup" => {
                    let id = string(0);
                    let run = db
                        .run_state(id)?
                        .ok_or_else(|| Error::not_found("Run not found."))?;
                    if run.status != cairn_contracts::RunStatus::Succeeded || run.recovery_pending {
                        return Err(Error::conflict("Use a settled successful fixture run."));
                    }
                    let attempt = cairn_installation::config::id();
                    db.save_checkpoint_boundary(id, &json!({
                        "runnerId": attempt,
                        "prepared": { "backend": "native", "isolated": true },
                        "settled": {
                            "status": "succeeded", "summary": run.summary, "finishedAt": run.finished_at
                        },
                        "pendingNativeCleanup": {
                            "attempt": attempt,
                            "state": "observing",
                            "until": cairn_installation::config::now() + 60_000,
                            "message": "Native disk cleanup is still pending."
                        }
                    }))?;
                    db.change_run(
                        id,
                        cairn_installation::runs::RunChanges {
                            recovery_pending: Some(true),
                            placement: Some(Box::new(
                                cairn_installation::nodes::run_placement::PlacementChanges {
                                    execution_backend: Some(Some("firecracker".to_owned())),
                                    ..Default::default()
                                },
                            )),
                            ..Default::default()
                        },
                    )?;
                    Value::Null
                }
                "events" => db
                    .events_fixture(
                        string(0),
                        arg(1).as_i64().unwrap_or(0),
                        arg(2).as_i64().unwrap_or(10000),
                    )?
                    .into(),
                "unconfirmedDelivery" => {
                    let mut message = db
                        .messages(string(0))?
                        .into_iter()
                        .find(|message| message["id"] == string(1))
                        .unwrap();
                    message["status"] = "cancelled".into();
                    db.put_message(&message)?
                }
                "chatMessages" => db.messages(string(0))?.into(),
                "event" => {
                    db.event(
                        string(0),
                        &EventKind::from_adapter(string(1)),
                        string(2),
                        args.get(3).filter(|v| !v.is_null()),
                    )?;
                    Value::Null
                }
                "waitObservationSource" => {
                    let run = db
                        .run(string(0))?
                        .ok_or_else(|| Error::not_found("Run not found"))?;
                    let agent = text(&run["snapshot"]["agent"], "id");
                    let condition: cairn_contracts::WaitCondition = serde_json::from_value(arg(2))?;
                    let cairn_contracts::WaitCondition::Plugin {
                        plugin_id,
                        condition_type,
                        ..
                    } = &condition
                    else {
                        return Err(Error::bad("Expected a plugin condition"));
                    };
                    let name = condition_type
                        .strip_prefix(&format!("{plugin_id}_"))
                        .ok_or_else(|| Error::bad("Invalid condition type"))?;
                    let instance_id = cairn_installation::config::id();
                    let mut instance = cairn_installation::plugins::connections::Connection::draft(
                        &instance_id,
                        plugin_id,
                        json!({}),
                        Vec::new(),
                    );
                    instance.name = "Wait observation fixture".into();
                    instance.enabled = true;
                    instance.revision = cairn_installation::config::id();
                    db.save_plugin_instance(&instance)?;
                    db.0.execute(
                        "INSERT INTO instance_grants(agent_id,instance_id,position)
                         SELECT ?1,?2,coalesce(max(position),-1)+1 FROM instance_grants WHERE agent_id=?1",
                        [agent, &instance_id],
                    )?;
                    let grant = cairn_contracts::PluginContributionGrant {
                        kind: cairn_contracts::PluginContributionKind::Condition,
                        name: name.to_owned(),
                        resources: Vec::new(),
                    };
                    let digest = cairn_installation::auth::hex_digest(&serde_json::to_string(&(
                        condition,
                        arg(3),
                    ))?);
                    let source = json!({
                        "agent": agent, "project_origin": null, "package": null,
                        "instances": [{
                            "id": instance_id, "revision": instance.revision,
                            "grant": cairn_installation::auth::hex_digest(&serde_json::to_string(&grant)?),
                        }],
                    });
                    db.0.execute(
                        "INSERT INTO wait_observation_sources(chat_id,wakeup_id,observation_digest,source,resumed_display_source)
                         VALUES(?1,?2,?3,?4,?4)",
                        rusqlite::params![string(0), string(1), digest, source.to_string()],
                    )?;
                    Value::Null
                }
                "seedEvents" => {
                    let events = arg(1);
                    let events = events
                        .as_array()
                        .ok_or_else(|| Error::bad("Expected fixture events"))?;

                    for event in events {
                        db.event(
                            string(0),
                            &EventKind::from_adapter(text(event, "type")),
                            text(event, "text"),
                            event.get("payload").filter(|value| !value.is_null()),
                        )?;
                    }

                    Value::Null
                }
                "insertArtifact" => {
                    db.insert_artifact(&serde_json::from_value(arg(0))?)?;
                    arg(0)
                }
                "set" => {
                    db.set(string(0), &arg(1), arg(2).as_i64())?;
                    Value::Null
                }
                "delete" => {
                    db.delete(string(0))?;
                    Value::Null
                }
                "clearEvents" => {
                    db.0.execute("DELETE FROM events WHERE chat_id=?", [string(0)])?;
                    Value::Null
                }
                _ => return Err(Error::bad("Unknown browser fixture operation")),
            };
            transaction.commit()?;
            result
        }
    };
    println!("{}", json!({ "result": result }));
    Ok(())
}

fn seed_paused_wait(
    db: &Db<'_>,
    chat_id: &str,
    title: &str,
    wakeup: &cairn_contracts::ChatWakeup,
) -> Result<()> {
    let mut chat = db
        .conversation(chat_id)?
        .ok_or_else(|| Error::bad("Fixture conversation not found."))?;
    let agent = db
        .agent_snapshot(&chat.agent_id)?
        .ok_or_else(|| Error::bad("Fixture agent not found."))?;
    let now = cairn_installation::config::now();
    db.add_run_fixture(&json!({
        "chatId": chat_id,
        "status": "cancelled",
        "createdAt": now,
        "finishedAt": now,
        "snapshot": { "agent": agent, "task": { "name": title }, "project": null },
        "chatExecution": {
            "messageId": wakeup.message_id,
            "text": title,
            "attachments": [],
            "recovery": false
        }
    }))?;

    chat.paused = true;
    chat.wakeup = Some(wakeup.clone());
    db.save_conversation(&chat)?;
    db.set(
        &format!("wait-takeover:{chat_id}"),
        &json!({
            "wakeupId": wakeup.id,
            "runId": chat_id,
            "turnId": wakeup.message_id,
            "requestedAt": now,
            "observation": { "state": "completed", "type": "time", "wakeAt": wakeup.wake_at }
        }),
        None,
    )?;

    db.event(
        chat_id,
        &EventKind::from_adapter("chat.sleep"),
        &wakeup.reason,
        Some(&serde_json::to_value(wakeup)?),
    )
}

// Startup's schema transaction can lose its WAL read snapshot to the real worker.
// Retry only initialization, never an action that could already have committed.
async fn initialize<T>(open: impl AsyncFn() -> Result<T>) -> Result<T> {
    for _ in 1..20 {
        match open().await {
            Err(error) if error.status == 500 => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            result => return result,
        }
    }
    open().await
}

#[path = "../tests/common/run_fixture.rs"]
mod run_fixture;
