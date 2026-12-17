use super::*;
use std::collections::BTreeMap;

pub fn catalog(api: &Api) -> Result {
    let projects = api.get("/projects")?;
    let skills = api.get("/skills")?;
    let mcps = api.get("/mcps")?;
    let nodes = api.get("/nodes")?;
    let mut groups = json!({});
    for (group, items) in [
        ("projects", &projects["projects"]),
        ("skills", &skills),
        ("mcps", &mcps["mcps"]),
        ("nodes", &nodes),
    ] {
        let mut options = BTreeMap::new();
        for item in rows(items) {
            let name = text(&item["name"]);
            let (id, caption) = if group == "skills" {
                let scope = text(&item["scope"]);
                let project = rows(&projects["projects"])
                    .iter()
                    .find(|p| p["id"] == scope)
                    .map(|p| text(&p["name"]))
                    .unwrap_or(scope);
                (format!("{scope}/{name}"), format!("{name} · {project}"))
            } else {
                (text(&item["id"]).to_owned(), name.to_owned())
            };
            if !id.is_empty() {
                options.insert(id, caption);
            }
        }
        groups[group] = json!(options);
    }
    Ok(groups)
}

pub fn controls(cx: &mut Cx, index: usize, selected: &V, options: &V) -> Div {
    let mut controls = row()
        .child(button(
            cx,
            format!("none-{index}"),
            "None",
            selected.as_array().is_some_and(Vec::is_empty),
            move |s, _, _| {
                s.params.set_grant(index, json!([]));
                s.confirmed = false
            },
        ))
        .child(button(
            cx,
            format!("all-{index}"),
            "All, including future",
            selected.is_null(),
            move |s, _, _| {
                s.params.set_grant(index, V::Null);
                s.confirmed = false
            },
        ));
    let mut entries = BTreeMap::new();
    if let Some(options) = options.as_object() {
        for (key, name) in options {
            entries.insert(key.as_str(), text(name));
        }
    }
    for key in rows(selected) {
        let title = if key == "00000000-0000-4000-8000-000000000002" {
            "Local node"
        } else {
            text(key)
        };
        entries.entry(text(key)).or_insert(title);
    }
    for (key, name) in entries {
        let id = json!(key);
        let checked = rows(selected).contains(&id);
        let mut next = rows(selected).to_vec();
        if checked {
            next.retain(|v| v != &id)
        } else {
            next.push(id)
        }
        controls = controls.child(button(
            cx,
            format!("{index}-{key}"),
            name,
            checked,
            move |s, _, _| {
                s.params.set_grant(index, V::Array(next.clone()));
                s.confirmed = false;
            },
        ));
    }
    controls
}
