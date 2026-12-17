use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct Selection {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub speed: String,
}

fn mention(value: &str, cursor: usize) -> Option<(usize, usize, String)> {
    let start = value.get(..cursor)?.rfind('$')?;
    if value[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '\\'))
    {
        return None;
    }
    let token = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let query = &value[start + 1..cursor];
    if !query.chars().all(token) {
        return None;
    }
    let end = cursor + value[cursor..].chars().take_while(|c| token(*c)).count();
    Some((start, end, query.into()))
}

fn available(skills: &V, access: &V, project: &str) -> BTreeMap<String, String> {
    let mut visible = BTreeMap::new();
    for skill in rows(skills) {
        let scope = text(&skill["scope"]);
        let name = text(&skill["name"]);
        if skill["valid"] != true {
            continue;
        }
        if scope != "global"
            && if project.is_empty() {
                !access["projects"].is_null()
                    && !rows(&access["projects"]).contains(&skill["scope"])
            } else {
                scope != project
            }
        {
            continue;
        }
        let grant = format!("{scope}/{name}");
        if !access["skills"].is_null() && !rows(&access["skills"]).iter().any(|s| s == &grant) {
            continue;
        }
        if scope != "global" || !visible.contains_key(name) {
            visible.insert(name.into(), text(&skill["description"]).into());
        }
    }
    visible
}

impl Cairn {
    pub fn suggest(&mut self, cx: &mut Cx) {
        let draft = self.draft.read(cx);
        if self.suggestions.is_some() || mention(&draft.value(), draft.cursor()).is_none() {
            return;
        }
        let (agent, project) = match self.page {
            Page::New => (self.agent.clone(), self.project.clone()),
            Page::Chat(_) => (
                text(&self.data["chat"]["agentId"]).into(),
                text(&self.data["chat"]["projectId"]).into(),
            ),
            _ => return,
        };
        let api = self.api.clone();
        let generation = self.generation;
        let scope = (agent.clone(), project.clone());
        self.suggestions = Some(BTreeMap::new());
        let task = cx.background_executor().spawn(async move {
            let agents = api.get("/agents")?;
            let profile = rows(&agents["agents"])
                .iter()
                .find(|a| a["id"] == agent)
                .ok_or("Unknown agent")?;
            Ok::<_, String>(available(
                &api.get("/skills")?,
                &profile["access"],
                &project,
            ))
        });
        cx.spawn(async move |view, c| {
            let result = task.await;
            let _ = view.update(c, |s, c| {
                if s.generation == generation
                    && s.suggestions.is_some()
                    && (s.page != Page::New || (scope.0 == s.agent && scope.1 == s.project))
                {
                    s.suggestions = result.ok();
                    c.notify()
                }
            });
        })
        .detach()
    }

    pub fn skill_choices(&self, cx: &mut Cx) -> Div {
        let mut choices = row();
        let Some(skills) = &self.suggestions else {
            return choices;
        };
        let draft = self.draft.read(cx);
        let Some((_, _, query)) = mention(&draft.value(), draft.cursor()) else {
            return choices;
        };
        for name in skills.keys().filter(|name| name.contains(&query)).take(8) {
            let skill = name.clone();
            choices = choices.child(button(
                cx,
                format!("skill-{name}"),
                format!(" ${name}"),
                false,
                move |s, w, c| {
                    s.draft.update(c, |field, c| {
                        let mut value = field.value().to_string();
                        if let Some((start, end, _)) = mention(&value, field.cursor()) {
                            let replacement = format!("${skill} ");
                            let cursor = start + replacement.len();
                            value.replace_range(start..end, &replacement);
                            field.set_value(value, w, c);
                            field.set_selected_range(cursor..cursor, c);
                            field.focus(w, c);
                        }
                    })
                },
            ))
        }
        choices
    }

    pub fn models(&mut self, provider: &str, cx: &mut Cx) {
        let provider = provider.to_string();
        self.picker_provider = provider.clone();
        self.model_catalog = V::Null;
        let generation = self.generation;
        let api = self.api.clone();
        let request = provider.clone();
        let task = cx.background_executor().spawn(async move {
            api.run(catalog::route("listModels"), &json!({"provider":request}))
        });
        cx.spawn(async move |view, c| {
            let result = task.await;
            let _ = view.update(c, |s, c| {
                if generation == s.generation && provider == s.picker_provider {
                    s.model_catalog = result.unwrap_or_else(|_| json!({"models":[]}));
                    c.notify()
                }
            });
        })
        .detach();
    }

    pub fn toggle_models(&mut self, cx: &mut Cx) {
        self.model_open = !self.model_open;
        if self.model_open {
            let agent = rows(&self.data["agents"])
                .iter()
                .find(|a| a["id"] == self.agent);
            let default = agent
                .map(|a| text(&a["provider"]))
                .unwrap_or_else(|| text(&self.data["chat"]["provider"]));
            let provider = if self.selection.provider.is_empty() {
                default
            } else {
                &self.selection.provider
            };
            let provider = if provider.is_empty() {
                "codex"
            } else {
                provider
            }
            .to_owned();
            self.models(&provider, cx);
        }
        cx.notify();
    }

    pub fn model_choices(&self, cx: &mut Cx) -> gpui_kit::Stateful<Div> {
        let mut providers = row();
        for (provider, label) in [
            ("codex", "Codex"),
            ("claude", "Claude"),
            ("opencode", "OpenCode"),
            ("antigravity", "Antigravity"),
        ] {
            providers = providers.child(button(
                cx,
                provider,
                label,
                self.picker_provider == provider,
                move |s, _, c| s.models(provider, c),
            ))
        }
        let mut panel = stack()
            .id("models")
            .max_h(px(210.))
            .overflow_y_scroll()
            .p_2()
            .child(providers);
        let mut choices = row().child(button(
            cx,
            "default-model",
            "Agent default",
            self.selection.provider.is_empty(),
            |s, _, _| s.selection = Selection::default(),
        ));
        let mut prefs = row();
        for model in rows(&self.model_catalog["models"])
            .iter()
            .filter(|m| m["hidden"] != true)
        {
            let key = text(&model["model"]).to_owned();
            let title = model["displayName"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(&key)
                .to_owned();
            let selected =
                self.selection.model == key && self.picker_provider == self.selection.provider;
            choices = choices.child(button(
                cx,
                format!("model-{key}"),
                title,
                selected,
                move |s, _, _| {
                    s.selection = Selection {
                        provider: s.picker_provider.clone(),
                        model: key.clone(),
                        ..Default::default()
                    };
                    if s.picker_provider == "opencode" {
                        s.plan = false
                    }
                },
            ));
            if selected {
                for effort in rows(&model["supportedReasoningEfforts"]) {
                    let key = text(&effort["reasoningEffort"]).to_owned();
                    prefs = prefs.child(button(
                        cx,
                        format!("reason-{key}"),
                        catalog::label(&key),
                        self.selection.effort == key,
                        move |s, _, _| s.selection.effort = key.clone(),
                    ))
                }
                for tier in rows(&model["serviceTiers"]) {
                    let key = text(&tier["id"]).to_owned();
                    prefs = prefs.child(button(
                        cx,
                        format!("speed-{key}"),
                        text(&tier["name"]),
                        self.selection.speed == key,
                        move |s, _, _| s.selection.speed = key.clone(),
                    ))
                }
            }
        }
        if self.model_catalog.is_null() {
            panel = panel.child(muted(cx, "Loading models…"))
        } else if rows(&self.model_catalog["models"]).is_empty() {
            panel = panel.child(muted(
                cx,
                "No models available. Check the coding agent connection.",
            ))
        }
        if self.selection.provider != "opencode" {
            prefs = prefs.child(button(cx, "plan", "Plan", self.plan, |s, _, _| {
                s.plan = !s.plan
            }));
        }
        panel.child(choices).child(prefs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_are_filtered_by_grant_and_project_and_shadow_global_names() {
        let skills = json!([{"name":"review","scope":"global","valid":true,"description":"global"},{"name":"review","scope":"app","valid":true,"description":"project"}]);
        assert_eq!(
            available(&skills, &json!({"skills":null}), "app")["review"],
            "project"
        );
        assert_eq!(
            available(&skills, &json!({"skills":["global/review"]}), "app")["review"],
            "global"
        );
        assert!(available(&skills, &json!({"skills":[]}), "app").is_empty());
        assert_eq!(mention("é $review", 6), Some((3, 10, "re".into())));
        assert!(mention("no$skill", 8).is_none());
    }
}
