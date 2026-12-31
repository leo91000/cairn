//! What packages give agents: commands in their conversation, Cairn MCP tools and
//! prompt instructions. Only agents the owner granted on an enabled instance get them,
//! and only through those instances.
use super::{
    connections::Connection,
    registry::{self, Package},
    scope::{self, Scope},
};
use crate::{
    error::{Error, Result},
    project_workspaces::authorize,
    service::Service,
    validation::text,
};
use cairn_contracts::PluginContributionKind as Kind;
use cairn_plugin_api::{Output, parse_arguments};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Active packages with agent access, each with the enabled instances granting `agent_id`.
async fn granted(
    s: &Service,
    agent_id: &str,
    plugin: Option<&str>,
    contribution: Option<(Kind, &str)>,
) -> Result<Vec<(Package, Vec<Connection>)>> {
    let mut by_plugin = BTreeMap::<String, Vec<Connection>>::new();
    for connection in s.store.plugin_instances().await? {
        if !connection.enabled || plugin.is_some_and(|plugin| plugin != connection.plugin_id) {
            continue;
        }
        let (agent, id) = (agent_id.to_owned(), connection.id.clone());
        let contribution = contribution.map(|(kind, name)| (kind, name.to_owned()));
        let allowed = s
            .store
            .read(move |db| match contribution {
                Some((kind, name)) => {
                    Ok(db.plugin_contribution(&agent, &id, kind, &name)?.is_some())
                }
                None => db.has_plugin_grant(&agent, &id),
            })
            .await?;
        if allowed {
            by_plugin
                .entry(connection.plugin_id.clone())
                .or_default()
                .push(connection);
        }
    }
    let mut output = Vec::new();
    for (plugin, mut instances) in by_plugin {
        let Ok(package) = registry::active(s, &plugin).await else {
            continue;
        };
        if package.manifest.agent_access.is_none() {
            continue;
        }
        instances.sort_by(|a, b| a.name.cmp(&b.name));
        output.push((package, instances));
    }
    Ok(output)
}

fn agent(run: &Value) -> (String, Value) {
    let agent = &run["snapshot"]["agent"];
    let id = text(agent, "id").to_owned();
    (id.clone(), json!({ "id": id, "name": text(agent, "name") }))
}

/// Prompt instructions from every package granting this run's agent, one paragraph each.
pub async fn instructions(s: &Service, run: &Value) -> Result<String> {
    if run["snapshot"]["delegation"] == "comparison" {
        return Ok(String::new());
    }

    let agent_id = text(&run["snapshot"]["agent"], "id");
    let packages = granted(s, agent_id, None, Some((Kind::Instructions, ""))).await?;
    let mut paragraphs = Vec::new();
    for (package, instances) in packages {
        let snapshot = super::grant_authorization::Snapshot::for_run(s, run, &package).await?;
        snapshot.recheck(s).await?;
        let expected = snapshot.clone();
        let agent_id = agent_id.to_owned();
        let github = (package.manifest.id == "github").then(|| run.clone());
        let (still_granted, links) = s
            .store
            .read(move |db| {
                expected.authorize(db)?;
                for instance in instances {
                    let current = super::connections::authorize(db, &instance)?;
                    if db
                        .plugin_contribution(&agent_id, &current.id, Kind::Instructions, "")?
                        .is_some()
                    {
                        let links = github
                            .as_ref()
                            .and_then(|run| crate::chats::github::automatic::context(db, run).ok())
                            .unwrap_or_default();
                        return Ok((true, links));
                    }
                }
                Ok((false, String::new()))
            })
            .await?;
        if !still_granted {
            continue;
        }

        let instructions = package.manifest.instructions.trim();
        if !instructions.is_empty() {
            paragraphs.push(instructions.to_owned());
        }
        if !links.is_empty() {
            paragraphs.push(links);
        }
    }
    Ok(paragraphs.join("\n"))
}

/// The run with `pluginInstructions` for its agent, for the launch prompt. A lookup
/// failure only leaves the instructions out.
pub async fn with_instructions(s: &Service, run: &Value) -> Value {
    let mut run = run.clone();
    run["pluginInstructions"] = json!(instructions(s, &run).await.unwrap_or_default());
    run
}

/// Command-line words from `{ args: [...] }`.
fn words(input: &Value) -> Result<Vec<String>> {
    input["args"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|word| word.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| Error::bad("Command arguments must be text."))
}

/// A live, authorized command catalog. No instance settings, secrets or script calls.
async fn help(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    let run = super::help::authorize_metadata(s, bearer).await?;
    let (agent_id, _) = agent(&run);
    let plugin = text(input, "plugin");
    let selected = text(input, "helpCommand");
    let packages = granted(s, &agent_id, (!plugin.is_empty()).then_some(plugin), None).await?;
    let mut output = String::new();
    for (package, instances) in packages {
        let snapshot =
            super::grant_authorization::Snapshot::capture(s, &agent_id, Some(bearer), &package)
                .await?;
        let manifest = package.manifest.clone();
        let commands = s
            .store
            .read(move |db| {
                snapshot.authorize(db)?;
                let mut commands = Vec::new();
                for command in &manifest.commands {
                    for instance in &instances {
                        let current = super::connections::authorize(db, instance)?;
                        if db
                            .plugin_contribution(
                                &snapshot.agent,
                                &current.id,
                                Kind::Command,
                                &command.name,
                            )?
                            .is_some()
                        {
                            commands.push(command.clone());
                            break;
                        }
                    }
                }
                Ok(commands)
            })
            .await?;
        if commands.is_empty() {
            continue;
        }
        if plugin.is_empty() {
            output.push_str(&format!(
                "  {:20} {}\n",
                package.manifest.id, package.manifest.name
            ));
        } else if selected.is_empty() {
            output = super::help::package(
                plugin,
                &package.manifest.name,
                &package.manifest.description,
                &commands,
            );
        } else if let Some(command) = commands.iter().find(|command| command.name == selected) {
            output = super::help::command(plugin, command);
        }
    }
    if plugin.is_empty() {
        output = if output.is_empty() {
            "No enabled plugin commands are granted to this agent.\n".to_owned()
        } else {
            format!(
                "Plugin packages with commands granted to this agent:\n\n{output}\nRun 'cairn plugin <package> --help' to discover its commands.\n"
            )
        };
    } else if output.is_empty() {
        return Err(Error::forbidden(
            "Plugin help unavailable: no enabled instance grants this command or package. Run 'cairn plugin --list' to check current command grants.",
        ));
    }
    Ok(json!({ "output": "text", "value": output }))
}

/// Runs `cairn plugin <plugin> <command> …` for the run holding `bearer`.
pub async fn command(s: &Service, bearer: &str, input: &Value) -> Result<Value> {
    if input["help"] == true || ["--help", "-h"].contains(&text(input, "command")) {
        return help(s, bearer, input).await;
    }
    super::help::authorize_metadata(s, bearer).await?;
    let plugin = text(input, "plugin");
    let unavailable = || Error::not_found("Plugin command not available.");
    let package = registry::active(s, plugin)
        .await
        .map_err(|_| unavailable())?;
    let name = text(input, "command");
    if !input["file"].is_object()
        && let Some(command) = package.manifest.command(name)
        && super::help::requested(command, &words(input)?)
    {
        return help(s, bearer, &json!({ "plugin": plugin, "helpCommand": name })).await;
    }
    // Metadata discovery above cannot resolve provider resources. Every real
    // command and file transfer retains the full asynchronous authority checks.
    let run = authorize(s, bearer).await?;
    let (agent_id, agent) = agent(&run);
    if let Some(file) = input.get("file").filter(|value| value.is_object()) {
        let instances = granted(s, &agent_id, Some(plugin), None)
            .await?
            .into_iter()
            .flat_map(|(_, instances)| instances)
            .collect::<Vec<_>>();
        if !package.manifest.permits_capability("files") {
            return Err(Error::forbidden(
                "This plugin has no approved file capability.",
            ));
        }
        let method = match text(file, "method") {
            "create" => "files.create",
            "append" => "files.append",
            "read" => "files.read",
            "delete" => "files.delete",
            _ => return Err(Error::bad("Unknown file transfer operation.")),
        };
        let snapshot =
            super::grant_authorization::Snapshot::capture(s, &agent_id, Some(bearer), &package)
                .await?;
        let authorities = instances
            .iter()
            .map(|instance| {
                (
                    instance.id.clone(),
                    super::management::Authority::agent_action(
                        instance.clone(),
                        snapshot.clone(),
                        None,
                    ),
                )
            })
            .collect();
        let scope = Scope::Contributions(
            Box::new(Scope::Agent {
                agent_id,
                instances,
            }),
            authorities,
        );
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(40),
            Box::pin(scope::call(s, &package, &scope, method, file)),
        )
        .await
        .map_err(|_| {
            Error::unavailable("Transfer authorization could not be resolved in time.")
        })??;
        return Ok(json!({ "output": "json", "value": result }));
    }
    let Some(command) = package.manifest.command(name) else {
        return Err(Error::bad(format!(
            "Unknown command. Run 'cairn plugin {plugin} --help' for commands granted to this agent."
        )));
    };
    let values = parse_arguments(command, &words(input)?).map_err(Error::bad)?;
    let instances = granted(s, &agent_id, Some(plugin), Some((Kind::Command, name)))
        .await?
        .into_iter()
        .flat_map(|(_, instances)| instances)
        .collect::<Vec<_>>();
    if instances.is_empty() {
        return Err(Error::forbidden(format!(
            "No enabled {} instance grants this agent.",
            package.manifest.name
        )));
    }
    let snapshot =
        super::grant_authorization::Snapshot::capture(s, &agent_id, Some(bearer), &package).await?;
    let scope = super::grant_authorization::contribution_scope(
        s,
        snapshot,
        instances,
        Kind::Command,
        name,
        &Value::Object(values.clone()),
    )
    .await?;
    let payload = json!({
        "command": name,
        "arguments": values,
        "agent": agent,
        "instances": scope.instances(),
    });
    let value = scope::invoke(s, &package, "command", payload, &scope).await?;
    Ok(match command.output {
        Output::Secret => {
            let value = value
                .as_str()
                .ok_or_else(|| Error::bad_gateway("The plugin returned no secret value."))?;
            json!({ "output": "secret", "value": value })
        }
        Output::Text => {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            json!({ "output": "text", "value": value })
        }
        Output::Json => json!({ "output": "json", "value": value }),
    })
}

/// Tool definitions for the run's agent, as Cairn MCP lists them.
pub async fn tools(s: &Service, bearer: &str) -> Result<Vec<Value>> {
    let run = authorize(s, bearer).await?;
    if run["snapshot"]["delegation"] == "comparison" {
        return Ok(Vec::new());
    }

    let (agent_id, _) = agent(&run);
    let mut output = Vec::new();
    for (package, _) in granted(s, &agent_id, None, None).await? {
        for tool in &package.manifest.tools {
            if !granted(
                s,
                &agent_id,
                Some(&package.manifest.id),
                Some((Kind::Tool, &tool.name)),
            )
            .await?
            .is_empty()
            {
                output.push(json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                }));
            }
        }
    }
    Ok(output)
}

/// Calls a package tool, or returns `None` when no granted package declares `name`.
pub async fn call_tool(
    s: &Service,
    bearer: &str,
    name: &str,
    input: &Value,
) -> Result<Option<Value>> {
    let run = authorize(s, bearer).await?;
    if run["snapshot"]["delegation"] == "comparison" {
        return Err(Error::forbidden(
            "Plugin tools are unavailable during a model comparison.",
        ));
    }

    let (agent_id, agent) = agent(&run);
    let Some((package, instances)) = granted(s, &agent_id, None, Some((Kind::Tool, name)))
        .await?
        .into_iter()
        .find(|(package, _)| package.manifest.tool(name).is_some())
    else {
        if granted(s, &agent_id, None, None)
            .await?
            .iter()
            .any(|(package, _)| package.manifest.tool(name).is_some())
        {
            return Err(Error::forbidden(
                "This plugin tool is not granted to the agent.",
            ));
        }
        return Ok(None);
    };
    let snapshot =
        super::grant_authorization::Snapshot::capture(s, &agent_id, Some(bearer), &package).await?;
    invoke_tool(s, &package, instances, snapshot, agent, name, input)
        .await
        .map(Some)
}

/// Use the ordinary scoped read tool. Discovery never borrows a different
/// account for the repository read than the one available for follow-up.
pub(crate) async fn open_pulls(
    s: &Service,
    run: &Value,
    project: &str,
    origin: &str,
    repository: &str,
) -> Result<(Value, super::grant_authorization::Snapshot)> {
    let name = "github_open_pull_requests";
    let (agent_id, agent) = agent(run);
    let (package, instances) = granted(s, &agent_id, Some("github"), Some((Kind::Tool, name)))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::forbidden("GitHub pull request reads unavailable."))?;
    let [instance] = instances.as_slice() else {
        return Err(Error::forbidden("Choose one GitHub account for discovery."));
    };
    let id = instance.id.clone();
    let mut snapshot = super::grant_authorization::Snapshot::for_run(s, run, &package).await?;
    snapshot.github_origin = Some((project.into(), crate::auth::hex_digest(origin)));
    let expected = snapshot.clone();
    s.store
        .read(move |db| {
            expected.authorize(db)?;
            super::conditions::github_grant_for(db, &agent_id, Some(&id))?;
            Ok(())
        })
        .await?;
    let input = json!({ "repository": repository, "limit": 50 });
    let output = invoke_tool(
        s,
        &package,
        instances,
        snapshot.clone(),
        agent,
        name,
        &input,
    )
    .await?;
    Ok((output, snapshot))
}

async fn invoke_tool(
    s: &Service,
    package: &Package,
    instances: Vec<Connection>,
    snapshot: super::grant_authorization::Snapshot,
    agent: Value,
    name: &str,
    input: &Value,
) -> Result<Value> {
    let tool = package
        .manifest
        .tool(name)
        .ok_or_else(|| Error::bad("Tool unavailable."))?;
    if !jsonschema::is_valid(&tool.input_schema, input) {
        return Err(Error::bad(format!("Invalid input for {name}.")));
    }
    let scope = super::grant_authorization::contribution_scope(
        s,
        snapshot,
        instances,
        Kind::Tool,
        name,
        input,
    )
    .await?;
    let payload = json!({
        "tool": name,
        "input": input,
        "agent": agent,
        "instances": scope.instances(),
    });
    scope::invoke(s, package, "tool", payload, &scope).await
}
