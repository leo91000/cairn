use crate::api::{Api, Result, id, rows, text};
use serde_json::{Value as V, json};
use std::sync::LazyLock;
use url::form_urlencoded::Serializer;

// Produced from the same route declarations as the Android and web clients.
static ROUTES: LazyLock<V> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../packages/contracts/generated/desktop.json"
    ))
    .unwrap()
});

static SCHEMAS: LazyLock<V> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../packages/contracts/generated/schemas.json"
    ))
    .unwrap()
});

pub fn routes() -> &'static [V] {
    rows(&ROUTES)
}

pub fn route(name: &str) -> &'static V {
    routes()
        .iter()
        .find(|r| r["name"] == name)
        .expect("unknown contract")
}

pub fn group(r: &V) -> &'static str {
    match text(&r["path"]).split('/').nth(1).unwrap_or_default() {
        "chats" | "reads" | "snoozes" => "Conversations",
        "agents" | "agent-avatars" | "usable-agents" => "Agents",
        "projects" => "Projects",
        "skills" => "Skills",
        "accounts" | "{provider}" => "Coding agents",
        "mcps" => "MCP",
        "nodes" => "Nodes",
        "hook-rules" | "hook-rule-triggerings" => "Rules",
        "plugins" => "Plugins",
        _ => "Settings",
    }
}

pub fn label(name: &str) -> String {
    let mut result = String::new();
    for c in name.chars() {
        if result.is_empty() {
            result.push(c.to_ascii_uppercase())
        } else if c.is_ascii_uppercase() {
            result.push(' ');
            result.push(c.to_ascii_lowercase())
        } else {
            result.push(c)
        }
    }
    result
}

fn schema(name: &str) -> &'static V {
    let s = &SCHEMAS["deserialize"][name];
    if s.is_null() {
        &SCHEMAS["serialize"][name]
    } else {
        s
    }
}

fn sample(s: &V, depth: usize) -> V {
    if depth > 9 {
        return V::Null;
    }
    if let Some(value) = s.get("default") {
        return value.clone();
    }
    if let Some(reference) = s["$ref"].as_str() {
        return sample(schema(reference.rsplit('/').next().unwrap()), depth + 1);
    }
    for key in ["oneOf", "anyOf", "allOf"] {
        if let Some(variant) = rows(&s[key]).first() {
            return sample(variant, depth + 1);
        }
    }
    if let Some(value) = s.get("const").or_else(|| s["enum"].get(0)) {
        return value.clone();
    }
    if let Some(fields) = s["properties"].as_object() {
        let mut result = json!({});
        for (key, field) in fields {
            if field.get("default").is_some() || rows(&s["required"]).iter().any(|k| k == key) {
                result[key] = sample(field, depth + 1);
            }
        }
        return result;
    }
    match text(&s["type"]) {
        "integer" | "number" => s.get("minimum").cloned().unwrap_or(json!(0)),
        "boolean" => false.into(),
        "array" => json!([]),
        "object" => json!({}),
        "string" => "".into(),
        _ => V::Null,
    }
}

pub fn template(r: &V, context: &V) -> V {
    let s = schema(text(&r["input"]));
    let mut result = sample(s, 0);
    if !result.is_object() {
        result = json!({})
    }
    if let Some(fields) = s["properties"].as_object() {
        for key in fields.keys() {
            if let Some(value) = context.get(key) {
                result[key] = value.clone();
            } else if key == "requestId" || key == "creationId" {
                result[key] = id().into()
            }
        }
    }
    for key in rows(&r["query"]) {
        let key = text(key);
        if result.get(key).is_none() {
            result[key] = V::Null
        }
    }
    if r["name"] == "createAgent" {
        // Match newAgentDraft. Null grants every present and future resource.
        let settings = &mut result["settings"];
        settings["reasoning"] = "".into();
        settings["access"]["backend"] = "auto".into();
        for resource in ["skills", "projects", "mcps"] {
            settings["access"][resource] = json!([]);
        }
    }
    result
}

pub fn variants(operation: &V) -> Vec<(String, V)> {
    let input = schema(text(&operation["input"]));
    rows(&input["oneOf"])
        .iter()
        .filter_map(|variant| {
            let body = sample(variant, 0);
            let kind = body["kind"].as_str().or_else(|| body["source"].as_str())?;
            Some((label(kind), body))
        })
        .collect()
}

pub fn schedule() -> V {
    let agent = &schema("CreateChatInput")["properties"]["agentId"]["default"];
    json!({
        "creationId":id(),
        "enabled":false,
        "definition":{
            "name":"",
            "description":"",
            "executionAgentId":agent,
            "trigger":{"type":"clock","cron":"0 9 * * 1-5","timezone":"Europe/Paris"},
            "limits":{"triggeringsPerHour":1,"conversationsPerHour":1},
            "steps":[{
                "type":"action","id":"start",
                "action":{
                    "type":"startAgent","agentId":agent,
                    "prompt":{"type":"literal","value":""}
                }
            }]
        }
    })
}

pub fn fields(r: &V) -> String {
    schema(text(&r["input"]))["properties"]
        .as_object()
        .map(|map| map.keys().cloned().collect::<Vec<_>>().join(", "))
        .unwrap_or_default()
}

pub fn segment(value: &str) -> Result<String> {
    if matches!(value, "" | "." | "..") {
        return Err("Missing or invalid identifier".into());
    }
    Ok(url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20"))
}

fn prepare(r: &V, input: &V) -> Result<(String, V)> {
    let mut path = String::new();
    for item in text(&r["path"]).split('/').skip(1) {
        path.push('/');
        if let Some(key) = item.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
            path.push_str(&segment(text(&input[key])).map_err(|_| format!("Enter {key}"))?);
        } else {
            path.push_str(item)
        }
    }

    let mut query = Serializer::new(String::new());
    for key in rows(&r["query"]) {
        let field = &input[text(key)];
        if field.is_null() && rows(&r["optionalQuery"]).contains(key) {
            continue;
        }
        if field.is_null() {
            return Err(format!("Enter {}", text(key)));
        }
        query.append_pair(
            text(key),
            &field
                .as_str()
                .map_or_else(|| field.to_string(), str::to_owned),
        );
    }
    let query = query.finish();
    if !query.is_empty() {
        path.push('?');
        path.push_str(&query)
    }
    let body = if let Some(key) = r["bodyField"].as_str() {
        input
            .get(key)
            .ok_or_else(|| format!("Enter {key}"))?
            .clone()
    } else if matches!(text(&r["method"]), "POST" | "PUT" | "PATCH") || r["name"] == "deleteChat" {
        input.clone()
    } else {
        V::Null
    };
    Ok((path, body))
}

impl Api {
    pub fn run(&self, r: &V, input: &V) -> Result {
        let (path, body) = prepare(r, input)?;
        let reply = self.call(text(&r["method"]), &path, &body)?;
        if r["deferred"] == true
            && let Some(operation) = reply["operation"].as_str()
        {
            let status = format!("/plugins/packages/operations/{}", segment(operation)?);
            for _ in 0..600 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let progress = self.get(&status)?;
                match text(&progress["state"]) {
                    "completed" => return Ok(progress["result"].clone()),
                    "cancelled" | "failed" => return Err(text(&progress["error"]).into()),
                    _ => {}
                }
            }
            return Err("Still running. Check the operation before retrying.".into());
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_routes_and_payloads() {
        for r in routes() {
            assert!(template(r, &json!({})).is_object());
            assert!(text(&r["path"]).starts_with('/'));
        }
        assert_eq!(
            prepare(
                route("sendChatMessage"),
                &json!({"chatId":"a","message":{"text":"hi"}})
            )
            .unwrap(),
            ("/chats/a/messages".into(), json!({"text":"hi"}))
        );
        assert_eq!(
            prepare(
                route("readSkillFile"),
                &json!({"scope":"a","name":"b /c","path":"x&y"})
            )
            .unwrap()
            .0,
            "/skills/a/b%20%2Fc/file?path=x%26y"
        );
        assert!(prepare(route("getChat"), &json!({"chatId":".."})).is_err());
        assert_eq!(
            prepare(route("listSkills"), &json!({})).unwrap().0,
            "/skills"
        );
    }
}

#[cfg(test)]
mod coverage {
    use super::*;

    #[test]
    fn every_generated_route_has_an_editable_input_and_a_resolvable_request() {
        let mut names = std::collections::HashSet::new();
        for r in routes() {
            let name = text(&r["name"]);
            assert!(names.insert(name));
            let mut input = template(r, &json!({}));
            for field in text(&r["path"])
                .split('/')
                .filter_map(|s| s.strip_prefix('{').and_then(|v| v.strip_suffix('}')))
            {
                assert!(input.get(field).is_some(), "{name} missing {field}");
                input[field] = json!("example")
            }
            for field in rows(&r["query"]) {
                input[text(field)] = json!("example")
            }
            let (path, body) = prepare(r, &input).unwrap_or_else(|e| panic!("{name} failed: {e}"));
            assert!(path.starts_with('/') && !path.contains('{'), "{name}");
            if let Some(key) = r["bodyField"].as_str() {
                assert!(input.get(key).is_some(), "{name} missing body");
                assert_eq!(body, input[key]);
            }
        }
        assert!(names.contains("getChat") && names.contains("createHookRule"));
    }

    #[test]
    fn editing_preserves_explicit_false_null_and_empty_grants() {
        let input = template(
            route("setChatPaused"),
            &json!({"chatId":"room","paused":false}),
        );
        assert_eq!(input, json!({"chatId":"room","paused":false}));
        let context = json!({"settings":{"access":{"skills":[],"nodes":null}}});
        let agent = template(route("replaceAgent"), &context);
        assert_eq!(agent["settings"], context["settings"]);
    }
}

#[cfg(test)]
mod defaults {
    use super::*;

    #[test]
    fn new_agent_starts_without_wildcard_access() {
        let agent = template(route("createAgent"), &json!({}));
        for field in ["projects", "skills", "mcps"] {
            assert_eq!(agent["settings"]["access"][field], json!([]))
        }
    }

    #[test]
    fn new_schedules_are_disabled_and_plugin_actions_are_selectable() {
        let rule = schedule();
        assert_eq!(rule["enabled"], false);
        assert!(rule["definition"]["executionAgentId"].is_string());
        assert!(
            variants(route("managePlugin"))
                .iter()
                .any(|(_, v)| v["kind"] == "signin")
        );
    }
}
