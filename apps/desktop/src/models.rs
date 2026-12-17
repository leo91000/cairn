use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct Selection {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub speed: String,
}

pub const PROVIDERS: [(&str, &str, &str); 4] = [
    ("codex", "Codex", "OpenAI"),
    ("claude", "Claude Code", "Anthropic"),
    ("opencode", "OpenCode", "Model providers"),
    ("antigravity", "Antigravity", "Google"),
];

pub fn label(value: &str) -> String {
    match value {
        "" => "Default".into(),
        "xhigh" => "Extra high".into(),
        other => catalog::label(&other.replace('_', " ")),
    }
}

fn first<'a>(values: &[&'a str]) -> &'a str {
    values
        .iter()
        .copied()
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

pub fn name(model: &V) -> &str {
    first(&[text(&model["displayName"]), text(&model["model"])])
}

fn route<'a>(model: &'a V, id: &str) -> Option<&'a V> {
    rows(&model["routes"]).iter().find(|r| r["model"] == id)
}

pub fn matches(model: &V, id: &str) -> bool {
    model["model"] == id || route(model, id).is_some()
}

pub fn matches_query(model: &V, query: &str) -> bool {
    query.is_empty()
        || format!("{} {}", name(model), text(&model["model"]))
            .to_lowercase()
            .contains(query)
}

pub fn visible(model: &V, selected: &str, inherited: &str) -> bool {
    (model["hidden"] != true || matches(model, selected))
        && (model["model"] != "default" || !inherited.is_empty() || selected == "default")
}

fn find<'a>(models: &'a [V], id: &str) -> &'a V {
    models.iter().find(|m| matches(m, id)).unwrap_or(&V::Null)
}

pub fn efforts<'a>(model: &'a V, id: &str) -> Vec<&'a V> {
    const ORDER: [&str; 8] = [
        "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
    ];
    let mut options = rows(&route(model, id).unwrap_or(model)["supportedReasoningEfforts"])
        .iter()
        .collect::<Vec<_>>();
    options.sort_by_key(|e| {
        ORDER
            .iter()
            .position(|v| e["reasoningEffort"] == *v)
            .unwrap_or(ORDER.len())
    });
    options.dedup_by_key(|e| text(&e["reasoningEffort"]));
    options
}

// Keep overrides separate from resolved values. An empty field on the wire
// follows future agent/conversation changes, even when it has a label today.
pub struct Resolved<'a> {
    pub provider: &'a str,
    pub source: &'static str,
    pub inherited: &'a str,
    pub fallback: &'a str,
    pub model: &'a V,
    pub id: &'a str,
    pub route: Option<&'a V>,
    pub effort_owner: &'static str,
    pub default_effort: &'a str,
    pub effort: &'a str,
    pub inherited_speed: &'a str,
    pub speed: &'a str,
    pub offered: bool,
    pub tier: Option<&'a V>,
    pub models: &'a [V],
}

impl<'a> Resolved<'a> {
    fn new(
        provider: &'a str,
        agent: &'a V,
        data: &'a V,
        catalog: &'a V,
        choice: &'a Selection,
    ) -> Self {
        let snapshot = &data["execution"]["snapshot"]["agent"];
        let defaults = &agent["codingAgentDefaults"][provider];
        let (source, base, extra) = if snapshot["provider"] == provider {
            let next = &data["chat"]["nextSelection"];
            (
                "Conversation",
                if next.is_object() { next } else { snapshot },
                &V::Null,
            )
        } else if agent["provider"] == provider {
            ("Agent", agent, defaults)
        } else if defaults.is_object() {
            ("Agent", defaults, &V::Null)
        } else if catalog["nativeDefaults"].is_object() {
            ("Installation", &catalog["nativeDefaults"], &V::Null)
        } else {
            ("", &V::Null, &V::Null)
        };
        let setting = |key: &str| first(&[text(&base[key]), text(&extra[key])]);
        let models = rows(&catalog["models"]);
        let inherited = setting("model");
        let default = models
            .iter()
            .find(|m| m["isDefault"] == true)
            .map(|m| text(&m["model"]))
            .unwrap_or_default();
        let fallback_id = first(&[inherited, default]);
        let fallback = first(&[name(find(models, fallback_id)), fallback_id]);
        let id = first(&[&choice.model, fallback_id]);
        let model = find(models, id);
        let follows_profile =
            agent["provider"].is_null() && source == "Agent" && !setting("reasoning").is_empty();
        let follows_default = (choice.model.is_empty() && !source.is_empty()) || follows_profile;
        let effort_owner = if follows_default { source } else { "Model" };
        let default_effort = first(&[
            if follows_default {
                setting("reasoning")
            } else {
                ""
            },
            text(&model["defaultReasoningEffort"]),
        ]);
        let effort = first(&[&choice.effort, default_effort]);
        let inherited_speed = setting("speed");
        let speed = first(&[&choice.speed, inherited_speed, "standard"]);
        let tier = rows(&model["serviceTiers"])
            .iter()
            .find(|t| t["id"] == speed);
        let offered = speed == "standard" || tier.is_some() || model["serviceTiers"].is_null();
        Self {
            provider,
            source,
            inherited,
            fallback,
            model,
            id,
            route: route(model, id),
            effort_owner,
            default_effort,
            effort,
            inherited_speed,
            speed,
            offered,
            tier,
            models,
        }
    }

    pub fn title(&self) -> String {
        let mut title = first(&[name(self.model), self.id, "Default model"]).to_string();
        if let Some(route) = self.route {
            title.push_str(&format!(" · {}", text(&route["providerName"])));
        }
        title
    }

    pub fn speed_name(&self, id: &str) -> String {
        self.models
            .iter()
            .flat_map(|m| rows(&m["serviceTiers"]))
            .find(|t| t["id"] == id)
            .map(|t| text(&t["name"]).to_string())
            .unwrap_or_else(|| label(id))
    }

    pub fn speed_tag(&self) -> Option<String> {
        if self.provider != "codex" || self.speed == "standard" || !self.offered {
            return None;
        }
        let mut name = self.speed_name(self.speed);
        if self.tier.is_none_or(|t| t["limited"] == true) {
            name.push_str(" requested")
        }
        Some(name)
    }
}

impl Selection {
    pub fn from_settings(settings: &V) -> Self {
        Self {
            provider: text(&settings["provider"]).into(),
            model: text(&settings["model"]).into(),
            effort: text(&settings["reasoning"]).into(),
            speed: text(&settings["speed"]).into(),
        }
    }

    pub fn apply(&self, settings: &mut V) {
        settings["provider"] = self.provider.clone().into();
        settings["model"] = self.model.clone().into();
        settings["reasoning"] = self.effort.clone().into();
        settings["speed"] = self.speed.clone().into();
    }

    // A turn in progress keeps its coding agent and settings. A change must
    // wait in the queue, even when submitted with the normal send shortcut.
    pub fn delivery_mode<'a>(&self, mode: &'a str, data: &V, plan: bool) -> &'a str {
        let run = &data["execution"];
        let agent = &run["snapshot"]["agent"];
        let changed = |value: &str, key: &str| !value.is_empty() && agent[key] != value;
        let speed = first(&[text(&agent["speed"]), "standard"]);
        if !matches!(text(&run["status"]), "queued" | "running" | "waiting")
            || data["chat"]["paused"] == true
            || !run["cancelRequestedAt"].is_null()
            || run["chatExecution"]["operation"] == "compact"
            || (plan && run["chatExecution"]["plan"] != true)
            || changed(&self.provider, "provider")
            || changed(&self.model, "model")
            || changed(&self.effort, "reasoning")
            || (!self.speed.is_empty() && self.speed != speed)
        {
            "queue"
        } else {
            mode
        }
    }

    pub fn choose_model(&mut self, model: String) {
        if self.model != model {
            self.model = model;
            self.effort.clear();
        }
    }

    pub fn choose_route(&mut self, model: &V, id: String, effort: String) {
        self.effort = if efforts(model, &id)
            .iter()
            .any(|e| e["reasoningEffort"] == effort)
        {
            effort
        } else {
            String::new()
        };
        self.model = id;
    }
}

pub struct Fields {
    pub query: Entity<InputState>,
    pub manual: Entity<InputState>,
    pub focus: gpui_kit::FocusHandle,
    pub reveal: std::cell::Cell<bool>,
}

#[derive(Default)]
pub struct Picker {
    pub fields: Option<Fields>,
    pub catalogs: BTreeMap<String, V>,
    pub connections: BTreeMap<String, Option<bool>>,
    pub scroll: gpui_kit::ScrollHandle,
    pub anchor: std::rc::Rc<std::cell::Cell<Bounds<gpui_kit::Pixels>>>,
    agent: Option<V>,
    agent_requested: bool,
    revision: u64,
    pub loading: bool,
    requested: String,
}

impl Picker {
    pub fn open(&self) -> bool {
        self.fields.is_some()
    }
}

impl Cairn {
    pub fn select_provider(&mut self, provider: &str) {
        self.selection = self
            .params
            .agent_settings()
            .filter(|settings| {
                self.page == Page::Form
                    && !self.params.agent_id().is_empty()
                    && settings["provider"] == provider
            })
            .map(Selection::from_settings)
            .unwrap_or_else(|| Selection {
                provider: provider.into(),
                ..Default::default()
            });
    }

    fn model_agent(&self) -> &V {
        if self.page == Page::Form {
            return self.picker.agent.as_ref().unwrap_or(&V::Null);
        }
        rows(&self.data["agents"])
            .iter()
            .find(|a| a["id"] == self.agent)
            .or(self.picker.agent.as_ref())
            .unwrap_or(&V::Null)
    }

    pub fn saved_provider(&self) -> &str {
        if self.page == Page::Form {
            return if self.params.agent_id().is_empty() {
                ""
            } else {
                self.params
                    .agent_settings()
                    .map(|settings| text(&settings["provider"]))
                    .unwrap_or_default()
            };
        }
        first(&[
            text(&self.data["execution"]["snapshot"]["agent"]["provider"]),
            text(&self.model_agent()["provider"]),
            text(&self.data["chat"]["provider"]),
            "codex",
        ])
    }

    pub fn model_provider(&self) -> &str {
        first(&[&self.selection.provider, self.saved_provider()])
    }

    pub fn model_catalog(&self) -> &V {
        self.picker
            .catalogs
            .get(self.model_provider())
            .unwrap_or(&V::Null)
    }

    pub fn resolved(&self) -> Resolved<'_> {
        Resolved::new(
            self.model_provider(),
            self.model_agent(),
            if self.page == Page::Form {
                &V::Null
            } else {
                &self.data
            },
            self.model_catalog(),
            &self.selection,
        )
    }

    pub fn prepare_models(&mut self, cx: &mut Cx) {
        if self.page == Page::Form && !self.params.agent_id().is_empty() {
            let item = rows(&self.data["agents"])
                .iter()
                .find(|a| a["id"] == self.params.agent_id());
            // The profile being edited is the override, not its own default.
            self.picker.agent =
                item.map(|a| json!({"codingAgentDefaults": a["codingAgentDefaults"]}));
        }
        if let Page::Chat(_) = self.page
            && !self.picker.agent_requested
        {
            self.picker.agent_requested = true;
            let id = text(&self.data["chat"]["agentId"]).to_owned();
            let api = self.api.clone();
            let generation = self.generation;
            let task = cx.background_executor().spawn(async move {
                let agents = api.get("/agents").ok()?;
                rows(&agents["agents"])
                    .iter()
                    .find(|a| a["id"] == id)
                    .cloned()
            });
            cx.spawn(async move |view, c| {
                let agent = task.await;
                let _ = view.update(c, |s, c| {
                    if generation == s.generation {
                        s.picker.agent = Some(agent.unwrap_or_default());
                        s.ensure_required_model();
                        c.notify();
                    }
                });
            })
            .detach();
        }
        if self.picker.requested != self.model_provider() {
            self.load_models(cx);
        }
    }

    fn ensure_required_model(&mut self) {
        if self.model_provider() != "opencode"
            || self.model_catalog()["connected"] != true
            || !self.selection.model.is_empty()
            || !self.resolved().source.is_empty()
            || (matches!(self.page, Page::Chat(_)) && self.picker.agent.is_none())
        {
            return;
        }
        let models = self.resolved().models;
        if let Some(model) = models
            .iter()
            .filter(|m| m["hidden"] != true)
            .min_by_key(|m| m["isDefault"] != true)
        {
            self.selection.model = text(&model["model"]).into();
        }
    }

    pub fn load_models(&mut self, cx: &mut Cx) {
        let provider = self.model_provider().to_owned();
        self.picker.requested = provider.clone();
        self.picker.loading = true;
        self.picker.revision += 1;
        let revision = self.picker.revision;
        let generation = self.generation;
        for (key, _, _) in PROVIDERS {
            let full = key == provider;
            if !full && !self.picker.open() {
                continue;
            }
            self.picker.connections.remove(key);
            let api = self.api.clone();
            let task = cx.background_executor().spawn(async move {
                let request = if full {
                    "listModels"
                } else {
                    "listModelAvailability"
                };
                api.run(catalog::route(request), &json!({"provider": key}))
            });
            cx.spawn(async move |view, c| {
                let result = task.await;
                let _ = view.update(c, |s, c| {
                    if generation != s.generation || revision != s.picker.revision {
                        return;
                    }
                    let connected = result.as_ref().ok().and_then(|v| v["connected"].as_bool());
                    s.picker.connections.insert(key.into(), connected);
                    if full {
                        s.picker.loading = false;
                        let catalog = s.picker.catalogs.entry(key.into()).or_default();
                        match result {
                            Ok(mut value) => {
                                if connected == Some(true)
                                    && value["stale"] == true
                                    && rows(&value["models"]).is_empty()
                                    && catalog["models"].is_array()
                                {
                                    value["models"] = catalog["models"].take();
                                }
                                *catalog = value;
                            }
                            Err(error) => catalog["error"] = error.into(),
                        }
                        s.ensure_required_model();
                    }
                    c.notify()
                });
            })
            .detach();
        }
    }

    pub fn close_models(&mut self, w: &mut Window, cx: &mut Cx) {
        self.picker.fields = None;
        if self.page == Page::Form {
            self.confirmed = false;
        } else {
            self.draft.update(cx, |v, c| v.focus(w, c));
        }
        cx.notify();
    }

    pub fn show_models(&mut self, w: &mut Window, cx: &mut Cx) {
        let query = input(w, cx, "Search models…");
        let manual = input(w, cx, "Use the provider default");
        manual.update(cx, |v, c| v.set_value(self.selection.model.clone(), w, c));
        cx.subscribe(&query, |_, _, _: &InputEvent, c| c.notify())
            .detach();
        cx.subscribe(&manual, |s, field, event: &InputEvent, c| {
            if matches!(event, InputEvent::Change)
                && s.picker.open()
                && rows(&s.model_catalog()["models"]).is_empty()
            {
                s.selection
                    .choose_model(field.read(c).value().trim().chars().take(100).collect());
                c.notify();
            }
        })
        .detach();
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        self.picker.fields = Some(Fields {
            query,
            manual,
            focus,
            reveal: std::cell::Cell::new(true),
        });
        self.picker.scroll = Default::default();
        self.load_models(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> V {
        json!({
            "nativeDefaults": {"model": "installation"},
            "models": [
                {
                    "model": "quick",
                    "displayName": "Quick coder",
                    "isDefault": true,
                    "defaultReasoningEffort": "low",
                    "serviceTiers": [{"id": "priority", "name": "Fast"}]
                },
                {
                    "model": "deep",
                    "displayName": "Deep thinker",
                    "defaultReasoningEffort": "medium",
                    "serviceTiers": []
                }
            ]
        })
    }

    #[test]
    fn resolves_agent_conversation_and_installation_without_pinning_defaults() {
        let catalog = catalog();
        let choice = Selection::default();
        let agent = json!({
            "provider": "codex",
            "model": "quick",
            "codingAgentDefaults": {"codex": {"model": "deep", "reasoning": "high", "speed": "priority"}}
        });
        let resolved = Resolved::new("codex", &agent, &V::Null, &catalog, &choice);
        assert_eq!(resolved.title(), "Quick coder");
        assert_eq!(resolved.effort, "high");
        assert_eq!(resolved.speed_tag().as_deref(), Some("Fast"));

        let data = json!({
            "execution": {"snapshot": {"agent": {"provider": "codex", "model": "quick"}}},
            "chat": {"nextSelection": {"model": "deep", "reasoning": "ultra"}}
        });
        let resolved = Resolved::new("codex", &agent, &data, &catalog, &choice);
        assert_eq!(resolved.source, "Conversation");
        assert_eq!(resolved.title(), "Deep thinker");
        assert_eq!(resolved.effort, "ultra");
        assert_eq!(resolved.speed, "standard");

        let other = Resolved::new("claude", &agent, &data, &catalog, &choice);
        assert_eq!(other.source, "Installation");
        assert_eq!(other.title(), "installation");
        assert!(choice.model.is_empty());
    }

    #[test]
    fn selecting_an_explicit_model_resets_reasoning_but_retains_requested_speed() {
        let mut catalog = catalog();
        let agent = json!({"provider": "codex", "model": "quick", "reasoning": "high"});
        let mut choice = Selection {
            speed: "priority".into(),
            effort: "xhigh".into(),
            ..Default::default()
        };
        choice.choose_model("deep".into());
        let r = Resolved::new("codex", &agent, &V::Null, &catalog, &choice);
        assert_eq!(r.effort, "medium");
        assert_eq!(r.speed, "priority");
        assert!(!r.offered);
        assert_eq!(r.speed_tag(), None);
        catalog["models"][1]["serviceTiers"] = V::Null;
        let r = Resolved::new("codex", &agent, &V::Null, &catalog, &choice);
        assert_eq!(r.speed_tag().as_deref(), Some("Fast requested"));
        choice.choose_model(String::new());
        let r = Resolved::new("codex", &agent, &V::Null, &catalog, &choice);
        assert_eq!(r.effort, "high");
        assert_eq!(r.speed_tag().as_deref(), Some("Fast"));
    }

    #[test]
    fn pinning_a_route_keeps_only_shared_efforts_and_saved_hidden_choices() {
        let model = json!({
            "model": "auto/ling",
            "displayName": "Ling",
            "hidden": true,
            "routes": [
                {
                    "model": "go/ling",
                    "providerName": "Go",
                    "supportedReasoningEfforts": [
                        {"reasoningEffort": "high"},
                        {"reasoningEffort": "low"},
                        {"reasoningEffort": "high"}
                    ]
                },
                {
                    "model": "zen/ling",
                    "providerName": "Zen",
                    "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]
                }
            ]
        });
        let mut choice = Selection::default();
        assert!(!visible(&model, "", ""));
        choice.choose_route(&model, "go/ling".into(), "high".into());
        assert_eq!(choice.effort, "high");
        assert!(visible(&model, &choice.model, ""));
        let options = efforts(&model, &choice.model);
        assert_eq!(options.len(), 2);
        assert_eq!(options[0]["reasoningEffort"], "low");
        let catalog = json!({"models": [model]});
        let r = Resolved::new("opencode", &V::Null, &V::Null, &catalog, &choice);
        assert_eq!(r.title(), "Ling · Go");
        choice.choose_route(&model, "zen/ling".into(), "high".into());
        assert!(choice.effort.is_empty());
    }

    #[test]
    fn search_and_profile_selection_use_catalog_ids_without_changing_grants() {
        let catalog = catalog();
        let quick = &catalog["models"][0];
        assert!(matches_query(quick, "coder"));
        assert!(matches_query(quick, "quick"));
        assert!(!matches_query(quick, "other"));

        let mut settings = json!({
            "provider": "codex",
            "model": "quick",
            "reasoning": "high",
            "speed": "priority",
            "access": {"skills": []}
        });
        let saved = Selection::from_settings(&settings);
        let mut edited = saved.clone();
        edited.choose_model("deep".into());
        edited.apply(&mut settings);
        assert_eq!(settings["model"], "deep");
        assert_eq!(settings["reasoning"], "");
        assert_eq!(settings["speed"], "priority");
        assert_eq!(settings["access"], json!({"skills": []}));
        saved.apply(&mut settings);
        assert_eq!(settings["reasoning"], "high");
    }

    #[test]
    fn only_a_compatible_running_turn_can_be_steered() {
        let data = json!({"execution": {
            "status": "running",
            "snapshot": {"agent": {"provider": "codex", "model": "quick", "reasoning": "low"}}
        }});
        let mut choice = Selection {
            provider: "codex".into(),
            model: "quick".into(),
            speed: "standard".into(),
            ..Default::default()
        };
        assert_eq!(choice.delivery_mode("steer", &data, false), "steer");
        assert_eq!(choice.delivery_mode("queue", &data, false), "queue");
        assert_eq!(choice.delivery_mode("steer", &data, true), "queue");
        choice.effort = "high".into();
        assert_eq!(choice.delivery_mode("steer", &data, false), "queue");
        choice.choose_model("deep".into());
        assert_eq!(choice.delivery_mode("steer", &data, false), "queue");
        choice.choose_model("quick".into());
        choice.speed = "priority".into();
        assert_eq!(choice.delivery_mode("steer", &data, false), "queue");
    }
}
