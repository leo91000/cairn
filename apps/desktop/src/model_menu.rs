use super::*;
use gpui_kit::{FontWeight, SharedString, Stateful, component::Icon};
use models::{PROVIDERS, Resolved, efforts, label, matches, name, visible};

fn accent(cx: &App) -> gpui_kit::Rgba {
    color(cx, NAV, 0x8db8e8)
}

fn raised(cx: &App) -> gpui_kit::Rgba {
    color(cx, 0xffffff, 0x1e1e27)
}

fn soft(cx: &App) -> gpui_kit::Rgba {
    color(cx, 0xe3edf7, 0x20344a)
}

fn brand(key: &str, side: f32) -> Icon {
    let svg: &[u8] = match key {
        "claude" => include_bytes!("../assets/claude.svg"),
        "opencode" => include_bytes!("../assets/opencode.svg"),
        "antigravity" => include_bytes!("../assets/googlegemini.svg"),
        _ => include_bytes!("../assets/openai.svg"),
    };
    Icon::default().data(svg).size(px(side)).flex_shrink_0()
}

fn brand_color(key: &str, cx: &App) -> gpui_kit::Rgba {
    match key {
        "claude" => color(cx, 0xb64c2d, 0xe58a68),
        "antigravity" => color(cx, 0x325bbd, 0x91adff),
        _ => color(cx, INK, 0xf3f2f7),
    }
}

fn caption(cx: &App, value: impl Into<String>) -> Div {
    muted(cx, value).text_size(px(11.)).line_height(px(16.))
}

fn section(cx: &App, title: &'static str) -> Div {
    caption(cx, title)
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
}

fn setting(cx: &App, key: &'static str, value: String) -> Div {
    strip().justify_between().child(caption(cx, key)).child(
        div()
            .text_color(accent(cx))
            .font_weight(FontWeight::BOLD)
            .child(value),
    )
}

fn chip(
    cx: &mut Cx,
    group: &'static str,
    key: &str,
    title: String,
    selected: bool,
    action: impl Fn(&mut Cairn, String) + 'static,
) -> Stateful<Div> {
    let id = key.to_owned();
    let highlight = hover(cx);
    strip()
        .gap_1()
        .id(SharedString::from(format!("{group}-{id}")))
        .rounded_full()
        .border_1()
        .border_color(line(cx))
        .px(px(11.))
        .h(px(30.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(selected, |el| {
            el.bg(accent(cx))
                .border_color(accent(cx))
                .text_color(color(cx, 0xffffff, 0x0f0f14))
                .child(icon("check", 12.))
        })
        .when(!selected, |el| el.hover(move |s| s.bg(highlight)))
        .when(
            group == "speed" && !key.is_empty() && key != "standard",
            |el| el.child(icon("gauge", 12.)),
        )
        .child(title)
        .on_click(cx.listener(move |s, _, _, c| {
            action(s, id.clone());
            c.notify()
        }))
}

fn route_label(item: &V) -> String {
    let billing = match text(&item["billing"]) {
        "subscription" => "Included",
        "credits" => "Credits",
        _ => "Your key",
    };
    format!("{} · {billing}", text(&item["providerName"]))
}

fn connections(cx: &mut Cx, title: &'static str, editing: bool) -> Stateful<Div> {
    // Following the settings link would throw away an unfinished agent form.
    if editing {
        return caption(cx, "Connect in Coding agents").id(title);
    }
    div()
        .id(title)
        .text_size(px(11.))
        .text_color(accent(cx))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .flex_shrink_0()
        .child(title)
        .on_click(cx.listener(|s, _, w, c| s.page(Page::Section("Coding agents"), w, c)))
}

impl Cairn {
    pub fn model_trigger(&self, cx: &mut Cx) -> Div {
        let r = self.resolved();
        let anchor = self.picker.anchor.clone();
        let highlight = hover(cx);
        let trigger = if self.page == Page::Form {
            strip()
                .id("agent-model-picker")
                .border_1()
                .border_color(line(cx))
                .rounded_lg()
                .p_3()
                .w_full()
                .cursor_pointer()
                .hover(move |el| el.bg(highlight))
                .on_click(cx.listener(|s, _, w, c| {
                    if !s.busy {
                        s.show_models(w, c)
                    }
                }))
                .child(
                    strip()
                        .size(px(34.))
                        .rounded_lg()
                        .justify_center()
                        .bg(hover(cx))
                        .text_color(brand_color(r.provider, cx))
                        .child(brand(r.provider, 20.)),
                )
                .child(
                    stack()
                        .gap_0()
                        .flex_1()
                        .child(caption(cx, provider_name(r.provider).to_uppercase()))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(r.title()),
                        )
                        .when(!r.effort.is_empty() || r.speed_tag().is_some(), |el| {
                            let mut summary = Vec::new();
                            if !r.effort.is_empty() {
                                summary.push(format!("{} reasoning", label(r.effort)))
                            }
                            if let Some(speed) = r.speed_tag() {
                                summary.push(speed)
                            }
                            el.child(caption(cx, summary.join(" · ")))
                        }),
                )
                .child(icon("chevron-down", 14.))
        } else {
            strip()
                .id("model-picker")
                .gap(px(7.))
                .h(px(32.))
                .px_2()
                .rounded_full()
                .bg(color(cx, CANVAS, 0x1c1c25))
                .hover(move |el| el.bg(highlight))
                .text_size(px(11.))
                .cursor_pointer()
                .on_click(cx.listener(|s, _, w, c| {
                    if !s.busy && (s.page == Page::Form || !s.data.is_null()) {
                        s.show_models(w, c)
                    }
                }))
                .child(
                    strip()
                        .text_color(brand_color(r.provider, cx))
                        .child(brand(r.provider, 14.)),
                )
                .child(
                    div()
                        .max_w(px(280.))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(r.title()),
                )
                .when(!r.effort.is_empty(), |el| {
                    el.child(caption(cx, format!("•  {}", label(r.effort))).whitespace_nowrap())
                })
                .when_some(r.speed_tag(), |el, speed| {
                    el.child(
                        strip()
                            .gap_1()
                            .text_color(accent(cx))
                            .child(icon("gauge", 12.))
                            .child(speed),
                    )
                })
                .child(strip().text_color(subtle(cx)).child(icon(
                    if self.picker.open() {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    },
                    12.,
                )))
        };
        div()
            .min_w_0()
            .when(self.page == Page::Form, |el| {
                el.max_w(px(480.)).w_full().flex_shrink_0()
            })
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(b) = bounds.first() {
                    anchor.set(*b)
                }
            })
            .child(trigger)
    }

    fn coding_agents(&self, cx: &mut Cx, provider: &str, title: &str) -> Div {
        let mut group = stack()
            .gap_2()
            .flex_shrink_0()
            .child(section(cx, "CODING AGENT"));
        let mut tiles = strip();
        let mut count = 0;
        let mut missing = vec![];
        let mut icons = strip().text_color(subtle(cx)).opacity(0.65);
        let mut checking = false;
        let mut failed = false;
        for (key, label, vendor) in PROVIDERS {
            let selected = provider == key;
            let retained = (selected && self.page != Page::Form) || key == self.saved_provider();
            let connection = self.picker.connections.get(key);
            let disconnected = connection == Some(&Some(false));
            if disconnected && !retained {
                missing.push(label);
                icons = icons.child(brand(key, 16.));
                continue;
            }
            if !retained {
                checking |= connection.is_none();
                failed |= connection == Some(&None);
            }
            let enabled = retained || connection == Some(&Some(true));
            let highlight = hover(cx);
            let outline = if matches!(key, "claude" | "antigravity") {
                brand_color(key, cx)
            } else {
                accent(cx)
            };
            let tile = stack()
                .id(key)
                .flex_1()
                .gap_0()
                .min_h(px(84.))
                .py_2()
                .items_center()
                .justify_center()
                .border_1()
                .rounded(px(11.))
                .border_color(line(cx))
                .when(selected, |el| {
                    el.border_2()
                        .border_color(outline)
                        .bg(color(cx, 0xf3f5f7, 0x262835))
                })
                .when(!enabled, |el| el.opacity(0.5))
                .when(enabled && !selected, |el| {
                    el.cursor_pointer()
                        .hover(move |e| e.bg(highlight))
                        .on_click(cx.listener(move |s, _, w, c| {
                            s.select_provider(key);
                            s.show_models(w, c);
                        }))
                })
                .child(
                    strip()
                        .mb(px(6.))
                        .text_color(brand_color(key, cx))
                        .child(brand(key, 22.)),
                )
                .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                .child(caption(cx, vendor).text_size(px(10.)))
                .when(disconnected, |el| {
                    el.child(caption(cx, "Connection required"))
                });
            tiles = tiles.child(tile);
            count += 1;
            if count % 2 == 0 {
                group = group.child(tiles);
                tiles = strip();
            }
        }
        if count % 2 != 0 {
            group = group.child(tiles.child(div().flex_1()))
        }
        if !missing.is_empty() {
            group = group.child(
                strip()
                    .border_1()
                    .border_dashed()
                    .border_color(color(cx, 0xd4cfc5, 0x393947))
                    .rounded(px(11.))
                    .px_3()
                    .py(px(10.))
                    .child(icons)
                    .child(caption(cx, missing.join(", ")).min_w_0().flex_1())
                    .when(self.owner(), |el| {
                        el.child(connections(cx, "Connect more →", self.page == Page::Form))
                    })
                    .when(!self.owner(), |el| el.child(caption(cx, "Not connected"))),
            );
        }
        if checking {
            group = group.child(caption(cx, "Checking connections…"))
        } else if failed {
            group = group.child(caption(
                cx,
                "Some connections couldn’t be checked. Refresh to retry.",
            ))
        }
        if self.page != Page::Form
            && self.data["execution"].is_object()
            && self.saved_provider() != provider
            && self.model_catalog()["connected"] != false
        {
            let notice = format!(
                "The next message starts a new {title} session with this chat’s context and existing files."
            );
            group = group.child(caption(cx, notice).p_2().rounded_lg().bg(soft(cx)));
        }
        group
    }

    fn route_options(&self, cx: &mut Cx, r: &Resolved) -> Div {
        let routes = rows(&r.model["routes"])
            .iter()
            .filter(|v| v["hidden"] != true || v["model"] == r.id)
            .collect::<Vec<_>>();
        let panel = stack()
            .gap_2()
            .bg(raised(cx))
            .rounded_lg()
            .mx(px(10.))
            .mb(px(10.))
            .px_3()
            .py(px(10.));
        if routes.len() == 1 {
            return panel.child(caption(cx, format!("Via {}", route_label(routes[0]))));
        }
        if routes.is_empty() {
            return panel;
        }
        let current = r.route.map(|v| text(&v["providerName"])).unwrap_or("Auto");
        let mut choices = row().gap(px(6.));
        for (id, title) in std::iter::once((text(&r.model["model"]), "Auto".to_string()))
            .chain(routes.iter().map(|v| (text(&v["model"]), route_label(v))))
        {
            choices = choices.child(chip(cx, "route", id, title, r.id == id, |s, id| {
                let resolved = s.resolved();
                let effort = resolved.effort.to_owned();
                let model = resolved.model.clone();
                s.selection.choose_route(&model, id, effort);
            }));
        }
        let note = if r.route.is_some() {
            format!("Runs only on {current}. When its limit is reached, the run waits.")
        } else {
            let order = routes
                .iter()
                .map(|v| text(&v["providerName"]))
                .collect::<Vec<_>>()
                .join(", then ");
            format!("Tries {order}, in your Connections order.")
        };
        panel
            .child(setting(cx, "Connection", current.into()))
            .child(choices)
            .child(caption(cx, note))
            .child(div().h_px().bg(line(cx)))
    }

    fn preferences(&self, cx: &mut Cx, r: &Resolved) -> Div {
        let choice = &self.selection;
        let owner = r.effort_owner;
        let mut default = format!("{owner} default");
        if !r.default_effort.is_empty() {
            default.push_str(&format!(" · {}", label(r.default_effort)))
        }
        let set = |s: &mut Cairn, key| s.selection.effort = key;
        let mut options = row().gap(px(6.)).child(chip(
            cx,
            "effort",
            "",
            default,
            choice.effort.is_empty(),
            set,
        ));
        let efforts = efforts(r.model, r.id);
        let mut note = if r.model.is_null() {
            "Catalog unavailable for this model. The saved setting is kept."
        } else if efforts.is_empty() {
            "This model has no reasoning setting."
        } else {
            ""
        };
        let mut supported = choice.effort.is_empty();
        for effort in efforts {
            let key = text(&effort["reasoningEffort"]);
            if key == r.effort {
                note = text(&effort["description"]);
                supported = true;
            }
            options = options.child(chip(
                cx,
                "effort",
                key,
                label(key),
                key == choice.effort,
                set,
            ));
        }
        let mut panel = self
            .route_options(cx, r)
            .child(setting(cx, "Reasoning", label(r.effort)))
            .child(options);
        if !supported {
            panel = panel.child(
                caption(
                    cx,
                    format!(
                        "{} isn’t offered. Choose a supported level or use the default.",
                        label(&choice.effort)
                    ),
                )
                .text_color(color(cx, 0xb24231, 0xffac94)),
            )
        } else if !note.is_empty() {
            panel = panel.child(caption(cx, note));
        }
        if r.provider != "codex" {
            return panel.child(caption(
                cx,
                format!("{} has no speed setting.", provider_name(r.provider)),
            ));
        }
        let tiers = rows(&r.model["serviceTiers"]);
        if tiers.is_empty() && choice.speed.is_empty() && r.inherited_speed.is_empty() {
            return panel;
        }
        let default = if r.inherited_speed.is_empty() {
            "Default · Standard".to_owned()
        } else {
            format!("{} default · {}", r.source, r.speed_name(r.inherited_speed))
        };
        let set = |s: &mut Cairn, key| s.selection.speed = key;
        let mut options = row()
            .gap(px(6.))
            .child(chip(cx, "speed", "", default, choice.speed.is_empty(), set))
            .child(chip(
                cx,
                "speed",
                "standard",
                "Standard".into(),
                choice.speed == "standard",
                set,
            ));
        for tier in tiers {
            let id = text(&tier["id"]);
            options = options.child(chip(
                cx,
                "speed",
                id,
                text(&tier["name"]).to_owned(),
                id == choice.speed,
                set,
            ));
        }
        if !choice.speed.is_empty() && choice.speed != "standard" && r.tier.is_none() {
            options = options.child(
                strip()
                    .rounded_full()
                    .bg(accent(cx))
                    .text_color(raised(cx))
                    .text_size(px(11.))
                    .px_3()
                    .h(px(30.))
                    .opacity(0.65)
                    .child(icon("check", 12.))
                    .child(r.speed_name(&choice.speed)),
            );
        }
        let speed = if r.offered {
            r.speed_name(r.speed)
        } else {
            "Standard".into()
        };
        panel = panel
            .child(div().my(px(2.)).h_px().bg(line(cx)))
            .child(setting(cx, "Speed", speed))
            .child(options);
        if !r.offered {
            panel.child(
                caption(
                    cx,
                    format!(
                        "Codex doesn’t list {} for this model. Turns will likely run at Standard.",
                        r.speed_name(r.speed)
                    ),
                )
                .text_color(color(cx, 0x8a5010, 0xf0bf82)),
            )
        } else if let Some(tier) = r.tier {
            let mut description = text(&tier["description"]).to_owned();
            if description.is_empty() {
                description = format!("{} speed", r.speed_name(r.speed))
            }
            if tier["limited"] == true {
                description.push_str(
                    " · Not every Codex account confirms it. Each turn reports the actual speed.",
                )
            }
            panel.child(caption(cx, description)).child(
                div()
                    .id("usage")
                    .text_size(px(11.))
                    .text_color(accent(cx))
                    .cursor_pointer()
                    .child("How speed uses your plan ↗")
                    .on_click(|_, _, cx| {
                        cx.open_url("https://learn.chatgpt.com/docs/agent-configuration/speed")
                    }),
            )
        } else {
            panel.child(caption(cx, "Codex’s standard speed and usage."))
        }
    }

    fn model_card(&self, cx: &mut Cx, r: &Resolved, option: OptionRow) -> Div {
        let OptionRow {
            key,
            title,
            note,
            selected,
            recommended,
        } = option;
        let highlight = hover(cx);
        let mut info = stack().gap(px(2.)).min_w_0().flex_1().child(
            row()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .when(recommended, |el| {
                    el.child(
                        section(
                            cx,
                            if matches!(r.provider, "opencode" | "antigravity") {
                                "Provider default"
                            } else {
                                "Recommended"
                            },
                        )
                        .text_color(accent(cx))
                        .bg(soft(cx))
                        .rounded_full()
                        .px_2(),
                    )
                }),
        );
        if !note.is_empty() {
            info = info.child(caption(cx, note).line_clamp(if selected { 4 } else { 2 }))
        }
        let check = strip()
            .size(px(20.))
            .flex_shrink_0()
            .rounded_full()
            .justify_center()
            .when(selected, |el| {
                el.bg(accent(cx))
                    .text_color(raised(cx))
                    .child(icon("check", 12.))
            })
            .when(!selected, |el| {
                el.border_1().border_color(color(cx, 0xd4cfc5, 0x393947))
            });
        let head = strip()
            .id(SharedString::from(format!("model-{key}")))
            .px(px(14.))
            .py_3()
            .gap_3()
            .rounded(px(11.))
            .child(info)
            .child(check)
            .when(!selected, |el| {
                el.cursor_pointer()
                    .hover(move |e| e.bg(highlight))
                    .on_click(cx.listener(move |s, _, w, c| {
                        s.selection.choose_model(key.clone());
                        if let Some(fields) = &s.picker.fields {
                            fields.reveal.set(true);
                            fields
                                .manual
                                .update(c, |v, c| v.set_value(key.clone(), w, c));
                        }
                        c.notify()
                    }))
            });
        stack()
            .flex_shrink_0()
            .gap_0()
            .rounded(px(11.))
            .border_1()
            .border_color(raised(cx))
            .bg(color(cx, 0xf9f8f6, 0x202029))
            .child(head)
            .when(selected, |el| {
                el.bg(soft(cx))
                    .border_color(accent(cx))
                    .child(self.preferences(cx, r))
            })
    }

    pub fn model_menu(&self, w: &Window, cx: &mut Cx) -> Div {
        let fields = self.picker.fields.as_ref().unwrap();
        let r = self.resolved();
        let provider = provider_name(r.provider);
        let catalog = self.model_catalog();
        let bounds = self.picker.anchor.get();
        let viewport = w.viewport_size();
        let width = bounds
            .size
            .width
            .max(px(400.))
            .min(viewport.width - px(24.));
        let left = bounds
            .origin
            .x
            .min(viewport.width - width - px(12.))
            .max(px(12.));
        let down = bounds.origin.y < viewport.height - bounds.bottom();
        let inset = if down {
            bounds.bottom()
        } else {
            viewport.height - bounds.origin.y
        };
        let inset = (inset + px(8.))
            .min(viewport.height - px(100.))
            .max(px(12.));
        let height = (viewport.height - inset - px(12.)).min(px(640.));
        let header = strip()
            .flex_shrink_0()
            .child(
                stack()
                    .flex_1()
                    .gap_0()
                    .child(heading("Agent & model").text_size(px(14.)))
                    .child(caption(
                        cx,
                        if self.page == Page::Form {
                            "Default for this agent’s runs"
                        } else {
                            "Applies to the next message"
                        },
                    )),
            )
            .child(action_icon(
                cx,
                "refresh-models",
                "refresh-cw",
                "Refresh models and connections",
                |s, _, c| s.load_models(c),
            ))
            .child(action_icon(
                cx,
                "close-models",
                "x",
                "Close",
                Self::close_models,
            ));
        let mut panel = stack()
            .id("model-scroll")
            .overflow_y_scroll()
            .track_scroll(&self.picker.scroll)
            .gap(px(6.))
            .p_4()
            .max_h(height - px(2.))
            .line_height(px(19.));
        let mut intro = stack()
            .flex_shrink_0()
            .gap(px(6.))
            .child(header.mb(px(12.)))
            .child(self.coding_agents(cx, r.provider, provider).mb(px(10.)))
            .child(section(cx, "MODEL").flex_shrink_0().mb(px(2.)));
        if catalog["connected"] == false {
            panel = panel
                .child(intro)
                .child(
                    caption(
                        cx,
                        format!("{provider} needs a connection. Connect this coding agent or choose another one."),
                    )
                    .py_2(),
                )
                .when(self.owner(), |el| {
                    el.child(connections(cx, "Open Connections →", self.page == Page::Form))
                })
                .child(caption(cx, r.title()));
        } else {
            if r.provider == "opencode" {
                let note = "Models from your connections · Access depends on your provider’s plan, balance and Privacy settings.";
                intro = intro.child(caption(cx, note).p_2());
            } else if r.provider == "antigravity" {
                let note = "Each model runs only on compatible Antigravity connections (Gemini API key, Google Cloud or Google account).";
                intro = intro.child(caption(cx, note).p_2());
            }
            let visible = r
                .models
                .iter()
                .filter(|m| visible(m, &self.selection.model, r.inherited))
                .collect::<Vec<_>>();
            let search = visible.len() > 6;
            let query = if search {
                fields.query.read(cx).value().trim().to_lowercase()
            } else {
                String::new()
            };
            if search {
                intro = intro.child(
                    strip()
                        .flex_shrink_0()
                        .rounded_lg()
                        .bg(hover(cx))
                        .px_3()
                        .child(icon("search", 14.))
                        .child(Input::new(&fields.query).appearance(false).bordered(false)),
                );
            }
            if !text(&catalog["error"]).is_empty() {
                intro = intro.child(
                    caption(cx, text(&catalog["error"])).child(
                        div()
                            .id("retry-models")
                            .cursor_pointer()
                            .text_color(accent(cx))
                            .child("Retry")
                            .on_click(cx.listener(|s, _, _, c| {
                                s.load_models(c);
                                c.notify()
                            })),
                    ),
                );
            }
            panel = panel.child(intro);
            let mut cards = Vec::new();
            if r.provider != "opencode" || !r.inherited.is_empty() {
                cards.push(OptionRow::default_for(&r, &self.selection.model));
            }
            let mut found = false;
            for m in visible {
                let key = text(&m["model"]);
                if !models::matches_query(m, &query) {
                    continue;
                }
                found = true;
                cards.push(OptionRow {
                    key: key.into(),
                    title: name(m).into(),
                    note: text(&m["description"]).into(),
                    recommended: m["isDefault"] == true,
                    selected: !self.selection.model.is_empty() && matches(m, &self.selection.model),
                });
            }
            if !self.selection.model.is_empty() && r.model.is_null() {
                cards.push(OptionRow {
                    key: r.id.into(),
                    title: r.id.into(),
                    note: "Saved model · not in the current catalog".into(),
                    recommended: false,
                    selected: true,
                });
            }
            for (index, card) in cards.into_iter().enumerate() {
                if card.selected
                    && !self.picker.loading
                    && fields.reveal.replace(false)
                    && index != 0
                {
                    // The header, provider tiles and search occupy the first scroll item.
                    self.picker.scroll.scroll_to_item(index + 1);
                }
                panel = panel.child(self.model_card(cx, &r, card));
            }
            if r.models.is_empty() {
                panel = if self.picker.loading {
                    panel.child(caption(cx, "Loading models…"))
                } else {
                    panel
                        .child(caption(cx, "Model name"))
                        .child(Input::new(&fields.manual))
                };
            } else if !found && !query.is_empty() {
                panel = panel.child(caption(cx, format!("No models match “{query}”.")));
            }
        }
        let dialog = div()
            .absolute()
            .left(left)
            .when(down, |el| el.top(inset))
            .when(!down, |el| el.bottom(inset))
            .w(width)
            .max_h(height)
            .occlude()
            .bg(raised(cx))
            .border_1()
            .border_color(line(cx))
            .rounded(px(18.))
            .shadow_xl()
            .overflow_hidden()
            .track_focus(&fields.focus)
            .child(panel);
        div()
            .absolute()
            .inset_0()
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|s, _, w, c| s.close_models(w, c)),
            ))
            .child(dialog)
    }
}

fn provider_name(key: &str) -> &'static str {
    PROVIDERS
        .iter()
        .find(|p| p.0 == key)
        .map(|p| p.1)
        .unwrap_or("Codex")
}

struct OptionRow {
    key: String,
    title: String,
    note: String,
    selected: bool,
    recommended: bool,
}

impl OptionRow {
    fn default_for(r: &Resolved, selected: &str) -> Self {
        let alias = r.models.iter().find(|m| m["model"] == "default");
        let (title, description) = match r.source {
            "Conversation" => (
                "Conversation model".into(),
                "keep this conversation’s setting".into(),
            ),
            "Agent" => ("Agent default".into(), "the agent’s setting".into()),
            "Installation" => (
                "Installation default".into(),
                "the installation’s setting".into(),
            ),
            _ => {
                let provider = provider_name(r.provider);
                let mut title = format!("{provider} default");
                if r.provider == "claude"
                    && let Some(alias) = alias
                    && !name(alias).starts_with("Default")
                {
                    title.push_str(&format!(" · {}", name(alias)))
                }
                (title, format!("chosen by {provider}"))
            }
        };
        let note = if r.source.is_empty()
            && let Some(alias) = alias
            && !text(&alias["description"]).is_empty()
        {
            text(&alias["description"]).into()
        } else if !r.fallback.is_empty() {
            format!("{} · {description}", r.fallback)
        } else if r.source.is_empty() {
            "Follow provider settings".into()
        } else {
            "Follow the agent’s model".into()
        };
        Self {
            key: String::new(),
            title,
            note,
            selected: selected.is_empty(),
            recommended: r.source.is_empty() && alias.is_some(),
        }
    }
}
