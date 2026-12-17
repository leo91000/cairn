use super::*;
use catalog::label;

enum Control {
    Grants(V),
    Palette,
    Step { index: usize, count: usize },
    Trigger,
    Handler,
    Text(Entity<InputState>),
    Multiline(Entity<TextareaState>),
    Toggle(bool),
    Choices { selected: Vec<V>, field: V },
}

struct Field {
    path: String,
    title: String,
    control: Control,
}

#[derive(Default)]
pub struct Form {
    initial: V,
    fields: Vec<Field>,
    secret: bool,
    pub advanced: bool,
    extra: bool,
}

fn advanced_agent(path: &str) -> bool {
    path.starts_with("/review/")
        || path.starts_with("/settings/access/mcpTools")
        || matches!(
            path,
            "/settings/exclusiveNodes"
                | "/settings/nodePriorities"
                | "/settings/plugins"
                | "/revision"
                | "/agentId"
                | "/creationId"
        )
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

impl Form {
    pub fn new(body: &V, w: &mut Window, cx: &mut Cx) -> Self {
        let mut form = Self {
            initial: body.clone(),
            ..Self::default()
        };
        form.collect(body, "", "", w, cx);
        if body["settings"]["access"].is_object() {
            form.fields.sort_by_key(|field| match field.path.as_str() {
                "/settings/name" => 0,
                "/settings/description" => 1,
                "/settings/instructions" => 2,
                "/settings/provider" => 3,
                "/settings/model" => 4,
                "/settings/reasoning" => 5,
                "/settings/speed" => 6,
                "/settings/timeoutMinutes" => 7,
                _ if advanced_agent(&field.path) => 9,
                _ => 8,
            });
            for field in &mut form.fields {
                field.title = field.title.trim_start_matches("Settings  /  ").to_owned()
            }
        }
        form
    }

    pub fn set_grant(&mut self, index: usize, value: V) {
        if let Some(Field {
            control: Control::Grants(selection),
            ..
        }) = self.fields.get_mut(index)
        {
            *selection = value
        }
    }

    pub fn question(&mut self, question: &V, w: &mut Window, cx: &mut Cx) {
        self.fields.clear();
        for field in rows(&question["fields"]) {
            let path = format!("/answer/answers/{}", escape(text(&field["id"])));
            let title = text(&field["title"]);
            let choices = !rows(&field["options"]).is_empty();
            if choices {
                self.fields.push(Field {
                    path: format!("{path}/selected"),
                    title: title.into(),
                    control: Control::Choices {
                        selected: vec![],
                        field: field.clone(),
                    },
                });
            }
            self.add_input(
                format!("{path}/comment"),
                if choices { "Comment" } else { title }.into(),
                "",
                field["secret"] == true,
                w,
                cx,
            )
        }
    }

    fn add_input(
        &mut self,
        path: String,
        title: String,
        value: &str,
        secret: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.secret |= secret;
        let input = cx.new(|cx| {
            InputState::new(w, cx)
                .masked(secret)
                .default_value(value.to_owned())
        });
        cx.subscribe(&input, invalidate).detach();
        self.fields.push(Field {
            path,
            title,
            control: Control::Text(input),
        });
    }

    fn collect(&mut self, value: &V, path: &str, title: &str, w: &mut Window, cx: &mut Cx) {
        let visual = self.initial["definition"]["steps"].is_array();
        if visual && path == "/definition" {
            self.fields.push(Field {
                path: path.into(),
                title: "Rule editor".into(),
                control: Control::Handler,
            });
        }
        if visual && path == "/definition/trigger" {
            self.fields.push(Field {
                path: path.into(),
                title: "Trigger".into(),
                control: Control::Trigger,
            });
        }
        if visual
            && path.starts_with("/definition/")
            && matches!(
                path.rsplit('/').next(),
                Some("steps" | "then" | "otherwise" | "body")
            )
            && value.is_array()
        {
            if self.initial["definition"]["handler"].is_object() {
                return;
            }
            for (index, step) in rows(value).iter().enumerate() {
                let kind = if step["type"] == "action" {
                    text(&step["action"]["type"])
                } else {
                    text(&step["type"])
                };
                self.fields.push(Field {
                    path: path.into(),
                    title: format!("{} · {}. {}", title, index + 1, label(kind)),
                    control: Control::Step {
                        index,
                        count: rows(value).len(),
                    },
                });
                self.collect(step, &format!("{path}/{index}"), "", w, cx);
            }
            self.fields.push(Field {
                path: path.into(),
                title: format!("Add to {title}"),
                control: Control::Palette,
            });
            return;
        }
        if let Some(fields) = value.as_object()
            && !fields.is_empty()
        {
            for (key, child) in fields {
                if visual
                    && (key == "type"
                        || path.is_empty()
                            && matches!(key.as_str(), "creationId" | "revision" | "ruleId"))
                {
                    continue;
                }
                let name = if title.is_empty() {
                    label(key)
                } else {
                    format!("{title}  /  {}", label(key))
                };
                self.collect(child, &format!("{path}/{}", escape(key)), &name, w, cx);
            }
            return;
        }
        if path.is_empty() {
            return;
        }
        let field = path.rsplit('/').next().unwrap_or_default();
        let secret = !visual
            && matches!(
                field,
                "token" | "apiKey" | "clientSecret" | "secret" | "password" | "credential" | "code"
            );
        if path.starts_with("/settings/access/")
            && matches!(field, "projects" | "skills" | "mcps" | "nodes")
            && (value.is_array() || value.is_null())
        {
            self.fields.push(Field {
                path: path.into(),
                title: title.into(),
                control: Control::Grants(value.clone()),
            });
        } else if let Some(flag) = value.as_bool() {
            self.fields.push(Field {
                path: path.into(),
                title: title.into(),
                control: Control::Toggle(flag),
            });
        } else if matches!(
            field,
            "content" | "instructions" | "text" | "description" | "script"
        ) && value.is_string()
            || visual && matches!(field, "code" | "expression" | "value") && value.is_string()
        {
            let input = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(if field == "content" { 12 } else { 4 })
                    .default_value(text(value).to_owned())
            });
            cx.subscribe(&input, invalidate).detach();
            self.fields.push(Field {
                path: path.into(),
                title: title.into(),
                control: Control::Multiline(input),
            });
        } else {
            let formatted = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            self.add_input(path.into(), title.into(), &formatted, secret, w, cx);
        }
    }

    pub fn value(&self, cx: &App) -> Result {
        let mut result = self.initial.clone();
        for field in &self.fields {
            let slot = result.pointer_mut(&field.path).ok_or("Missing field")?;
            *slot = match &field.control {
                Control::Palette | Control::Step { .. } | Control::Trigger | Control::Handler => {
                    continue;
                }
                Control::Grants(value) => value.clone(),
                Control::Toggle(v) => V::Bool(*v),
                Control::Text(input) => {
                    let value = input.read(cx).value();
                    if slot.is_string() {
                        value.to_string().into()
                    } else {
                        serde_json::from_str(&value)
                            .map_err(|_| format!("Check the value of {}.", field.title))?
                    }
                }
                Control::Multiline(input) => input.read(cx).value().to_string().into(),
                Control::Choices { selected, field } => {
                    let min = field["minChoices"].as_u64().unwrap_or_default() as usize;
                    if selected.len() < min {
                        return Err(format!("Select at least {min} options."));
                    }
                    V::Array(selected.clone())
                }
            };
        }
        if let Some(allowed) = result["settings"]["access"]["mcps"].as_array().cloned()
            && let Some(tools) = result["settings"]["access"]["mcpTools"].as_object_mut()
        {
            tools.retain(|key, _| allowed.iter().any(|id| id == key));
        }
        Ok(result)
    }

    pub fn agent_settings(&self) -> Option<&V> {
        let settings = &self.initial["settings"];
        (settings["access"].is_object() && settings["provider"].is_string()).then_some(settings)
    }

    pub fn agent_id(&self) -> &str {
        text(&self.initial["agentId"])
    }

    pub fn render(&self, view: &Cairn, cx: &mut Cx) -> Div {
        let catalog = &view.form_catalog;
        let mut content = stack();
        let agent = self.initial["settings"]["access"].is_object();
        let mut advanced_header = false;
        for (i, field) in self.fields.iter().enumerate() {
            if self.agent_settings().is_some() {
                match field.path.as_str() {
                    "/settings/provider" => {
                        content = content.child(view.model_trigger(cx));
                        continue;
                    }
                    "/settings/model" | "/settings/reasoning" | "/settings/speed" => continue,
                    _ => {}
                }
            }
            if agent && advanced_agent(&field.path) {
                if !advanced_header {
                    advanced_header = true;
                    content = content.child(row().child(button(
                        cx,
                        "extra-agent",
                        "Advanced settings",
                        self.extra,
                        |s, _, _| s.params.extra = !s.params.extra,
                    )))
                }
                if !self.extra {
                    continue;
                }
            }
            let line = stack()
                .gap_1()
                .flex_shrink_0()
                .child(muted(cx, &field.title));
            content = content.child(match &field.control {
                Control::Grants(selected) => {
                    let key = field.path.rsplit('/').next().unwrap_or_default();
                    line.child(grants::controls(cx, i, selected, &catalog[key]))
                }
                Control::Handler => {
                    let name = if self.initial["definition"]["handler"].is_object() {
                        "Use visual steps"
                    } else {
                        "Use JavaScript"
                    };
                    row().child(rules::control(cx, &field.path, name, rules::Edit::Handler))
                }
                Control::Palette => rules::palette(&field.path, &field.title, cx),
                Control::Step { index, count } => {
                    let mut bar = strip().child(heading(&field.title)).child(div().flex_1());
                    if *index > 0 {
                        bar = bar.child(rules::control(
                            cx,
                            &field.path,
                            &format!("↑ {}", index + 1),
                            rules::Edit::Move(*index, -1),
                        ))
                    }
                    if index + 1 < *count {
                        bar = bar.child(rules::control(
                            cx,
                            &field.path,
                            &format!("↓ {}", index + 1),
                            rules::Edit::Move(*index, 1),
                        ))
                    }
                    card(cx).child(bar.child(rules::control(
                        cx,
                        &field.path,
                        &format!("Remove {}", index + 1),
                        rules::Edit::Remove(*index),
                    )))
                }
                Control::Trigger => {
                    let mut choices = row();
                    for (name, trigger) in [
                        (
                            "Schedule",
                            catalog::schedule()["definition"]["trigger"].clone(),
                        ),
                        ("Cairn", json!({"type":"cairn","hook":"questionAsked"})),
                        ("Plugin", json!({"type":"plugin","instanceId":"","hook":""})),
                    ] {
                        choices = choices.child(rules::control(
                            cx,
                            &field.path,
                            name,
                            rules::Edit::Set(trigger),
                        ))
                    }
                    for hook in rows(&catalog["hooks"])
                        .iter()
                        .filter(|h| h["trigger"]["type"] != "clock")
                    {
                        choices = choices.child(rules::control(
                            cx,
                            &field.path,
                            text(&hook["title"]),
                            rules::Edit::Set(hook["trigger"].clone()),
                        ))
                    }
                    line.child(choices)
                }
                Control::Text(v) => {
                    let preset: &[&str] = match field.path.as_str() {
                        "/settings/access/backend" => &["auto", "firecracker", "native"],
                        "/settings/access/sandbox" => &["read-only", "workspace-write", "yolo"],
                        "/settings/provider" => &["codex", "claude", "opencode", "antigravity"],
                        _ => &[],
                    };
                    let selected = v.read(cx).value();
                    let mut group = if preset.is_empty() {
                        line.child(Input::new(v))
                    } else {
                        let mut choices = row();
                        for &option in preset {
                            let input = v.clone();
                            choices = choices.child(button(
                                cx,
                                format!("choice-{i}-{option}"),
                                catalog::label(option),
                                selected == option,
                                move |s, w, c| {
                                    input.update(c, |f, c| f.set_value(option, w, c));
                                    s.confirmed = false;
                                },
                            ))
                        }
                        line.child(choices)
                    };
                    if let Some(parent) = field.path.strip_suffix("/action/tool") {
                        let mut choices = row();
                        for tool in rows(&catalog["tools"]) {
                            let caption = format!(
                                "{} · {}",
                                text(&tool["instanceName"]),
                                text(&tool["tool"])
                            );
                            choices = choices.child(rules::control(
                                cx,
                                &format!("{parent}/action"),
                                &caption,
                                rules::Edit::Tool(tool.clone()),
                            ))
                        }
                        group = group.child(choices)
                    }
                    if field.path.ends_with("/executionAgentId") || field.path.ends_with("/agentId")
                    {
                        let mut choices = row();
                        for agent in rows(&catalog["agents"]) {
                            choices = choices.child(rules::control(
                                cx,
                                &field.path,
                                text(&agent["name"]),
                                rules::Edit::Set(agent["agentId"].clone()),
                            ))
                        }
                        group = group.child(choices);
                    }
                    group
                }
                Control::Multiline(v) => line.child(Textarea::new(v)),
                Control::Toggle(flag) => line.child(row().child(button(
                    cx,
                    format!("toggle-{i}"),
                    if *flag { "On" } else { "Off" },
                    *flag,
                    move |s, _, _| {
                        if let Control::Toggle(v) = &mut s.params.fields[i].control {
                            *v = !*v;
                            s.confirmed = false
                        }
                    },
                ))),
                Control::Choices { selected, field } => {
                    let mut options = row();
                    for choice in rows(&field["options"]) {
                        let key = choice["id"].clone();
                        options = options.child(button(
                            cx,
                            format!("choice-{i}-{key}"),
                            text(&choice["label"]),
                            selected.contains(&key),
                            move |s, _, _| {
                                if let Control::Choices { selected, field } =
                                    &mut s.params.fields[i].control
                                {
                                    if selected.contains(&key) {
                                        selected.retain(|v| v != &key)
                                    } else {
                                        if field["mode"] == "single" {
                                            selected.clear()
                                        }
                                        if selected.len()
                                            < field["maxChoices"].as_u64().unwrap_or(u64::MAX)
                                                as usize
                                        {
                                            selected.push(key.clone())
                                        }
                                    }
                                    s.confirmed = false
                                }
                            },
                        ))
                    }
                    line.child(options)
                }
            })
        }
        if !self.secret && !self.fields.is_empty() {
            content = content.child(row().child(button(
                cx,
                "advanced",
                "Edit JSON",
                false,
                |s, w, c| match s.form_input(c) {
                    Ok(body) => {
                        s.editor
                            .update(c, |v, c| v.set_value(workspace::pretty(&body), w, c));
                        s.params.advanced = true;
                        s.confirmed = false;
                    }
                    Err(error) => s.error = error,
                },
            )))
        }
        content
    }
}

fn invalidate<T>(s: &mut Cairn, _: Entity<T>, event: &InputEvent, cx: &mut Cx) {
    if matches!(event, InputEvent::Change) {
        s.confirmed = false;
        cx.notify()
    }
}

impl Cairn {
    // The confirmation and advanced JSON editor must see the same overrides.
    pub fn form_input(&self, cx: &App) -> Result {
        let mut input = self.params.value(cx)?;
        if self.params.agent_settings().is_some() {
            self.selection.apply(&mut input["settings"]);
        }
        Ok(input)
    }
}
