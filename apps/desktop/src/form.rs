use super::*;
use catalog::label;

enum Control {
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
        form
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
        if path == "/definition/steps"
            && let [step] = rows(value)
            && step["action"]["type"] == "startAgent"
            && step["action"]["prompt"]["type"] == "literal"
        {
            self.collect(step, &format!("{path}/0"), "Conversation", w, cx);
            return;
        }
        if let Some(fields) = value.as_object()
            && !fields.is_empty()
        {
            for (key, child) in fields {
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
        let secret = matches!(
            field,
            "token" | "apiKey" | "clientSecret" | "secret" | "password" | "credential" | "code"
        );
        if let Some(flag) = value.as_bool() {
            self.fields.push(Field {
                path: path.into(),
                title: title.into(),
                control: Control::Toggle(flag),
            });
        } else if matches!(
            field,
            "content" | "instructions" | "text" | "description" | "script"
        ) && value.is_string()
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
        Ok(result)
    }

    pub fn render(&self, cx: &mut Cx) -> Div {
        let mut content = stack();
        for (i, field) in self.fields.iter().enumerate() {
            let line = stack()
                .gap_1()
                .flex_shrink_0()
                .child(muted(cx, &field.title));
            content = content.child(match &field.control {
                Control::Text(v) => line.child(Input::new(v)),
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
                |s, w, c| match s.params.value(c) {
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
