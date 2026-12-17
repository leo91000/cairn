use super::*;
use catalog::{fields, group, label, route, routes, template};

pub fn index(section: &str) -> &'static str {
    match section {
        "Agents" => "listAgents",
        "Projects" => "listProjects",
        "Skills" => "listSkills",
        "Rules" => "listHookRules",
        "Coding agents" => "listCodingAgentAccounts",
        "Plugins" => "listPluginPackages",
        "MCP" => "listMcps",
        "Settings" => "getInstallationSettings",
        _ => "getInstallationOverview",
    }
}

fn action(name: &str, method: &str, path: &str) -> V {
    json!({"name":name,"method":method,"path":path})
}

pub fn pretty(data: &V) -> String {
    serde_json::to_string_pretty(data).unwrap_or_default()
}

fn preference(
    cx: &mut Cx,
    symbol: &'static str,
    name: &'static str,
    description: &'static str,
    cta: &'static str,
    action: impl Fn(&mut Cairn, &mut Window, &mut Cx) + 'static,
) -> Div {
    strip()
        .border_t_1()
        .border_color(line(cx))
        .pt_5()
        .gap_3()
        .child(
            strip()
                .size(px(40.))
                .justify_center()
                .rounded_xl()
                .bg(color(cx, 0xe4edf6, 0x21354c))
                .child(icon(symbol, 19.)),
        )
        .child(
            stack()
                .flex_1()
                .gap_1()
                .child(heading(name))
                .child(muted(cx, description)),
        )
        .child(button(cx, name, cta, false, action))
}

impl Cairn {
    pub fn owner(&self) -> bool {
        rows(&self.session["installations"])
            .iter()
            .any(|i| i["id"] == self.api.installation && i["role"] == "owner")
    }

    pub fn account(&self, cx: &mut Cx) -> Div {
        let mut list = stack()
            .id("account")
            .overflow_y_scroll()
            .gap_5()
            .child(title("Settings"))
            .child(heading("Account"))
            .child(
                stack()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("Profile"),
                    )
                    .child(muted(cx, text(&self.session["account"]["email"]))),
            )
            .child(preference(
                cx,
                "bell",
                "Notifications",
                "Keep listening after closing the window. Use Ctrl+Q to quit.",
                if self.alerts.enabled {
                    "Turn off"
                } else {
                    "Turn on"
                },
                |s, w, c| {
                    if s.alerts.enabled {
                        s.alerts = Default::default();
                        c.dismiss_system_notification("cairn-unread").detach();
                        s.subscribe(w, c)
                    } else {
                        s.alerts.enabled = true;
                        s.subscribe(w, c)
                    }
                },
            ))
            .child(preference(
                cx,
                "computer",
                "Session",
                "Save this session in your system keychain.",
                "Save session",
                Self::remember,
            ))
            .child(
                heading("Installations")
                    .pt_4()
                    .border_t_1()
                    .border_color(line(cx)),
            );
        for installation in rows(&self.session["installations"]) {
            let id = text(&installation["id"]).to_owned();
            let online = installation["online"] == true;
            let name = text(&installation["name"]);
            let mut item = card(cx).child(heading(name)).child(muted(
                cx,
                format!(
                    "{}  ·  {}",
                    text(&installation["role"]),
                    if online { "Online" } else { "Offline" }
                ),
            ));
            let selected = id.clone();
            let mut controls = row().child(button(
                cx,
                format!("open-{id}"),
                "Open",
                true,
                move |s, w, c| {
                    if s.api.installation != selected {
                        s.api.installation = selected.clone();
                        s.plan_enabled = false;
                        s.agent.clear();
                        s.project.clear();
                        s.filtering = false;
                        s.unread = false;
                        s.filter.update(c, |f, c| f.set_value("", w, c));
                        s.drafts.clear();
                        s.chats = V::Null;
                        s.clear_draft(w, c);
                        s.selection = Default::default();
                    }
                    s.page(Page::Fil, w, c)
                },
            ));
            if installation["role"] == "owner" {
                let target = id.clone();
                controls = controls.child(button(
                    cx,
                    format!("manage-{id}"),
                    "Manage",
                    false,
                    move |s, _, _| s.toggle(&target),
                ));
            }
            if installation["role"] == "owner" && self.expanded == id {
                for (title, method, suffix, body) in [
                    ("Rename", "PATCH", "", json!({"name":name})),
                    (
                        "Subdomain",
                        "PUT",
                        "/subdomain",
                        json!({"slug":installation["slug"]}),
                    ),
                    ("Members", "GET", "/sharing", json!({})),
                    (
                        "Invite",
                        "POST",
                        "/sharing/invitations",
                        json!({"email":""}),
                    ),
                    (
                        "Cancel invite",
                        "DELETE",
                        "/sharing/invitations/{invitation}",
                        json!({"invitation":""}),
                    ),
                    (
                        "Remove member",
                        "DELETE",
                        "/sharing/members/{member}",
                        json!({"member":""}),
                    ),
                    ("Detach", "POST", "/detach", json!({})),
                    ("Forget", "DELETE", "", json!({})),
                ] {
                    let r = action(title, method, &format!("/installations/{id}{suffix}"));
                    controls = controls.child(button(
                        cx,
                        format!("{title}-{id}"),
                        title,
                        false,
                        move |s, w, c| s.edit(r.clone(), body.clone(), w, c),
                    ));
                }
            }
            item = item.child(controls);
            list = list.child(item)
        }

        let mut actions = row();
        let mut groups = [row(), row(), row(), row()];
        if self.options["passkeys"] == true {
            actions = actions
                .child(button(
                    cx,
                    "add-key",
                    "Add USB passkey",
                    false,
                    |s, w, c| s.passkey("register", w, c),
                ))
                .child(button(
                    cx,
                    "reauth-key",
                    "Confirm with security key",
                    false,
                    |s, w, c| s.passkey("reauth", w, c),
                ));
        }
        for provider in ["google", "github"] {
            if self.options[provider] == true {
                actions = actions.child(button(
                    cx,
                    provider,
                    format!("Link {}", label(provider)),
                    false,
                    move |s, w, c| s.oauth(provider, w, c),
                ))
            }
        }
        for (title, method, path, body) in [
            ("Claim code", "POST", "/installations/claim-code", json!({})),
            (
                "Review device",
                "POST",
                "/installations/device-claim/preview",
                json!({"code":""}),
            ),
            (
                "Approve device",
                "POST",
                "/installations/device-claim",
                json!({"code":"","confirmation":""}),
            ),
            ("Invitations", "GET", "/account/invitations", json!({})),
            (
                "Accept invitation",
                "POST",
                "/account/invitations/{invitation}/accept",
                json!({"invitation":""}),
            ),
            ("Sessions", "GET", "/account/sessions", json!({})),
            (
                "Revoke session",
                "DELETE",
                "/account/sessions/{session}",
                json!({"session":""}),
            ),
            (
                "Sign out elsewhere",
                "POST",
                "/account/sessions/revoke-others",
                json!({}),
            ),
            ("Account history", "GET", "/account/audit", json!({})),
            ("Sign-in methods", "GET", "/account/methods", json!({})),
            (
                "Remove method",
                "POST",
                "/account/methods/remove",
                json!({"id":""}),
            ),
            (
                "Send confirmation",
                "POST",
                "/account/email-code",
                json!({"email":self.session["account"]["email"]}),
            ),
            (
                "Confirm identity",
                "POST",
                "/account/reauth/email",
                json!({"challenge":"","code":""}),
            ),
            (
                "Delete account",
                "POST",
                "/account/delete",
                json!({"email":""}),
            ),
        ] {
            let index = match title {
                "Claim code" | "Review device" | "Approve device" | "Invitations"
                | "Accept invitation" => 0,
                "Sessions" | "Revoke session" | "Sign out elsewhere" | "Account history" => 1,
                "Delete account" => 3,
                _ => 2,
            };
            groups[index] = std::mem::replace(&mut groups[index], row()).child(button(
                cx,
                title,
                title,
                false,
                move |s, w, c| s.edit(action(title, method, path), body.clone(), w, c),
            ));
        }
        let [devices, sessions, methods, danger] = groups;
        for (name, buttons) in [
            ("Devices and invitations", devices),
            ("Active sessions", sessions),
            ("Sign-in methods", methods.child(actions)),
            ("Sensitive zone", danger),
        ] {
            list = list.child(
                stack()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(line(cx))
                    .pt_5()
                    .child(heading(name))
                    .child(buttons),
            )
        }
        div().child(list.size_full())
    }

    pub fn toggle(&mut self, key: &str) {
        self.expanded = if self.expanded == key {
            String::new()
        } else {
            key.to_owned()
        }
    }

    pub fn edit(&mut self, operation: V, body: V, w: &mut Window, cx: &mut Cx) {
        if self.page != Page::Form {
            self.previous = self.page.clone()
        }
        self.params = form::Form::new(&body, w, cx);
        self.form = operation;
        self.editor
            .update(cx, |v, cx| v.set_value(pretty(&body), w, cx));
        self.page(Page::Form, w, cx);
        self.form_catalog = V::Null;
        if let Some(settings) = self.params.agent_settings() {
            self.selection = models::Selection::from_settings(settings);
            self.prepare_models(cx);
        }
        if body["settings"]["access"].is_object() {
            self.request(
                w,
                cx,
                |api| grants::catalog(&api),
                |s, catalog, _, _| s.form_catalog = catalog,
            )
        } else if body["definition"]["steps"].is_array() {
            self.request(
                w,
                cx,
                |api| api.get("/hook-rules/catalog"),
                |s, reply, _, _| s.form_catalog = reply,
            )
        }
    }

    pub fn contract(&mut self, name: &str, context: V, w: &mut Window, cx: &mut Cx) {
        let r = route(name);
        if name == "replaceHookRule" && context["ruleId"].is_string() {
            self.request(
                w,
                cx,
                move |api| api.run(route("getHookRule"), &context),
                |s, current, w, c| {
                    let body = json!({
                        "ruleId": current["id"],
                        "revision": current["revision"],
                        "definition": current["definition"],
                    });
                    s.edit(route("replaceHookRule").clone(), body, w, c)
                },
            );
            return;
        }
        let mut body = template(r, &context);
        if name == "createHookRule" {
            body["enabled"] = json!(false);
            body["definition"]["executionAgentId"] =
                catalog::schedule()["definition"]["executionAgentId"].clone();
        }
        self.edit(r.clone(), body, w, cx)
    }

    fn execute(&mut self, w: &mut Window, cx: &mut Cx) {
        let input = if self.params.advanced {
            serde_json::from_str::<V>(&self.editor.read(cx).value())
                .map_err(|_| "The parameters must be valid JSON.".to_owned())
        } else {
            self.form_input(cx)
        };
        let input = match input {
            Ok(value) => value,
            Err(error) => {
                self.error = error;
                return;
            }
        };
        let r = self.form.clone();
        if r["method"] != "GET" && !self.confirmed {
            self.confirmed = true;
            return;
        }
        self.confirmed = false;
        self.request(
            w,
            cx,
            move |api| api.run(&r, &input),
            |s, result, w, c| {
                if s.form["path"] == "/account/delete" {
                    s.forget(c);
                    s.reset(w, c);
                    return;
                }
                if s.form["name"] == "answerChatQuestion" {
                    s.page(s.previous.clone(), w, c);
                    return;
                }
                if s.form["name"] == "deleteChat" {
                    s.page(Page::Fil, w, c);
                    return;
                }
                s.status = "Request completed".into();
                s.result = result;
            },
        )
    }

    pub fn form(&self, cx: &mut Cx) -> Div {
        let mut content = stack()
            .id("operation")
            .overflow_y_scroll()
            .child(
                row()
                    .child(button(cx, "back", "← Back", false, |s, w, c| {
                        s.page(s.previous.clone(), w, c)
                    }))
                    .child(heading(label(text(&self.form["name"])))),
            )
            .when(self.params.advanced, |panel| {
                panel.child(muted(
                    cx,
                    format!(
                        "{}   {}",
                        text(&self.form["method"]),
                        text(&self.form["path"])
                    ),
                ))
            });
        let variants = catalog::variants(&self.form);
        if !variants.is_empty() {
            let mut choices = row();
            for (name, body) in variants {
                choices = choices.child(button(
                    cx,
                    format!("variant-{name}"),
                    name,
                    false,
                    move |s, w, c| s.edit(s.form.clone(), body.clone(), w, c),
                ))
            }
            content = content.child(choices);
        }
        if self.params.advanced {
            content = content
                .child(muted(
                    cx,
                    format!("JSON parameters   {}", fields(&self.form)),
                ))
                .child(Textarea::new(&self.editor));
        } else {
            content = content.child(self.params.render(self, cx))
        }
        if !self.params.advanced
            && matches!(
                text(&self.form["name"]),
                "createHookRule" | "replaceHookRule"
            )
        {
            content = content.child(row().child(button(
                cx,
                "validate",
                "Validate rule",
                false,
                Self::validate_rule,
            )));
        }
        content = content.child(row().child(button(
            cx,
            "execute",
            if self.confirmed {
                "Confirm change"
            } else if self.form["method"] == "GET" {
                "Load"
            } else {
                "Review change"
            },
            true,
            Self::execute,
        )));
        if !self.result.is_null() {
            let output = pretty(&self.result);
            content = content.child(
                card(cx)
                    .child(button(
                        cx,
                        "copy-json",
                        "Copy result",
                        false,
                        move |_, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(output.clone()))
                        },
                    ))
                    .child(pretty(&self.result)),
            )
        }
        div().child(content.size_full())
    }

    pub fn section(&self, name: &'static str, cx: &mut Cx) -> Div {
        let filter = self.search.read(cx).value().to_lowercase();
        let mut list = stack().id(name).overflow_y_scroll().flex_1();
        let mut actions = row();
        let mut header = strip().child(title(name)).child(div().flex_1());
        let field = match name {
            "Rules" => "ruleId",
            "Projects" => "projectId",
            "Agents" => "agentId",
            "Plugins" => "pluginId",
            "Coding agents" => "accountId",
            "MCP" => "id",
            "Nodes" => "nodeId",
            "Skills" => "name",
            _ => "",
        };
        let bound = |r: &V| !field.is_empty() && text(&r["path"]).contains(&format!("{{{field}}}"));
        for r in routes()
            .iter()
            .filter(|r| group(r) == name && (!bound(r) || r["name"] == "saveSkill"))
        {
            let key = text(&r["name"]);
            if matches!(
                key,
                "createAgent"
                    | "createProject"
                    | "createMcp"
                    | "saveSkill"
                    | "connectCodingAgentAccount"
                    | "createNodeEnrollment"
                    | "installPluginPackage"
            ) {
                header = header.child(button(
                    cx,
                    key,
                    if key == "saveSkill" {
                        "New skill".to_string()
                    } else {
                        label(key)
                    },
                    true,
                    move |s, w, c| s.contract(key, json!({}), w, c),
                ));
            } else if key != "createHookRule" {
                actions = actions.child(button(cx, key, label(key), false, move |s, w, c| {
                    s.contract(key, json!({}), w, c)
                }));
            }
        }
        if name == "Rules" {
            header = header
                .child(button(cx, "schedule", "Schedule", true, |s, w, c| {
                    s.edit(route("createHookRule").clone(), catalog::schedule(), w, c)
                }))
                .child(action_icon(
                    cx,
                    "new-rule",
                    "plus",
                    "Create rule",
                    |s, w, c| s.contract("createHookRule", json!({}), w, c),
                ));
        }
        header = header.child(action_icon(
            cx,
            "more-actions",
            "ellipsis",
            "More actions",
            |s, _, _| s.toggle("all"),
        ));
        if name == "Settings" && self.owner() {
            for (title, method, path, body) in [
                ("MCP authorizations", "GET", "/tokens", json!({})),
                ("Create token", "POST", "/tokens", json!({"name":""})),
                (
                    "Revoke token",
                    "DELETE",
                    "/tokens/{grant}",
                    json!({"grant":""}),
                ),
            ] {
                actions = actions.child(button(cx, title, title, false, move |s, w, c| {
                    s.edit(action(title, method, path), body.clone(), w, c)
                }))
            }
        }
        if self.expanded == "all" || matches!(name, "Settings" | "Conversations") {
            list = list.child(card(cx).child(actions));
        }
        let key = match name {
            "Rules" => "rules",
            "Projects" => "projects",
            "Agents" => "agents",
            "Plugins" => "packages",
            "Coding agents" => "accounts",
            "MCP" => "mcps",
            _ => "",
        };
        let data = if key.is_empty() {
            &self.data
        } else {
            &self.data[key]
        };
        if let Some(fields) = data.as_object() {
            for (field, value) in fields {
                list = list.child(
                    stack()
                        .gap_1()
                        .py_2()
                        .border_b_1()
                        .border_color(line(cx))
                        .child(muted(cx, label(field)))
                        .child(value.as_str().map_or_else(|| pretty(value), str::to_owned)),
                );
            }
        }
        let mut detail = stack()
            .pt_16()
            .items_center()
            .child(card(cx).child(icon("sparkles", 28.)))
            .child(heading("Your rules, in one place"))
            .child(muted(
                cx,
                "Create a rule to answer events from your plugins.",
            ));
        let mut matches = 0;
        let mut tabs = strip().gap_4().border_b_1().border_color(line(cx));
        let filters = ["All", "Mine", "Stopped"];
        let accepts = |index: usize, item: &V| match index {
            1 => item["creatorAccountId"] == self.session["account"]["id"],
            2 => !rows(&item["blocks"]).is_empty(),
            _ => true,
        };
        if name == "Rules" {
            for (index, filter) in filters.into_iter().enumerate() {
                let count = rows(data)
                    .iter()
                    .filter(|item| accepts(index, item))
                    .count();
                tabs = tabs.child(
                    strip()
                        .id(filter)
                        .py_3()
                        .cursor_pointer()
                        .when(self.rule_filter == index, |t| {
                            t.border_b_2().border_color(color(cx, NAV, 0x8db8e8))
                        })
                        .on_click(cx.listener(move |s, _, _, c| {
                            s.rule_filter = index;
                            s.result = V::Null;
                            c.notify()
                        }))
                        .child(filter)
                        .child(muted(cx, count.to_string())),
                )
            }
        }
        for (i, item) in rows(data).iter().enumerate() {
            if (name == "Rules" && !accepts(self.rule_filter, item))
                || !item.to_string().to_lowercase().contains(&filter)
            {
                continue;
            }
            let title = ["name", "title", "label", "email", "id"]
                .iter()
                .find_map(|k| item[*k].as_str())
                .unwrap_or("Item");
            matches += 1;
            let record = item.clone();
            let is_open = self.result == *item;
            let subtitle = if name == "Rules" {
                if rows(&item["blocks"]).is_empty() {
                    "Active"
                } else {
                    "Stopped"
                }
            } else {
                ["description", "provider", "path", "status", "url"]
                    .iter()
                    .filter_map(|k| item[*k].as_str())
                    .find(|v| !v.is_empty())
                    .unwrap_or_default()
            };
            let mut summary = stack().gap_1().flex_1().min_w_0().child(
                div()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .truncate()
                    .child(title.to_owned()),
            );
            if !subtitle.is_empty() {
                summary = summary.child(muted(cx, subtitle).truncate())
            }
            let info = card(cx).child(
                strip()
                    .id(("item", i))
                    .cursor_pointer()
                    .gap_3()
                    .on_click(cx.listener(move |s, _, _, c| {
                        s.result = if is_open { V::Null } else { record.clone() };
                        s.expanded.clear();
                        c.notify()
                    }))
                    .child(avatar(title, 34.))
                    .child(summary)
                    .child(icon(
                        if is_open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        16.,
                    )),
            );
            if !is_open {
                list = list.child(info);
                continue;
            }
            let mut buttons = row();
            for r in routes().iter().filter(|r| group(r) == name && bound(r)) {
                let op = text(&r["name"]);
                let mut context = json!({(field):item["id"],"revision":item["revision"]});
                if name == "Skills" {
                    context = item.clone()
                }
                if op == "setHookRuleEnabled" {
                    context["enabled"] = rows(&item["blocks"])
                        .iter()
                        .any(|b| b["kind"] == "disabled")
                        .into()
                }
                if op == "updateMcp" {
                    let mut connection = template(r, &json!({}))["connection"].clone();
                    if let Some(fields) = connection.as_object_mut() {
                        for (key, value) in fields {
                            if let Some(current) = item.get(key) {
                                *value = current.clone()
                            }
                        }
                    }
                    context["connection"] = connection;
                }
                if matches!(op, "replaceAgent" | "replaceProject") {
                    let mut settings = item.clone();
                    if let Some(fields) = settings.as_object_mut() {
                        for key in [
                            "id",
                            "revision",
                            "avatar",
                            "origin",
                            "source",
                            "createdAt",
                            "codingAgentDefaults",
                        ] {
                            fields.remove(key);
                        }
                    }
                    context["settings"] = settings;
                }
                buttons = buttons.child(button(
                    cx,
                    format!("{op}-{i}"),
                    label(op),
                    false,
                    move |s, w, c| s.contract(op, context.clone(), w, c),
                ));
            }
            let mut panel = stack().child(buttons).child(row().child(button(
                cx,
                "record",
                "Details",
                false,
                |s, _, _| s.toggle("record"),
            )));
            if self.expanded == "record" {
                panel = panel.child(pretty(item))
            }
            if name == "Rules" {
                list = list.child(info);
                detail = stack()
                    .child(heading(title))
                    .child(muted(cx, text(&item["description"])))
                    .child(panel)
            } else {
                list = list.child(info.child(panel))
            }
        }
        if matches == 0 && !self.busy && !matches!(name, "Settings" | "Conversations") {
            list = list.child(
                stack()
                    .items_center()
                    .py_12()
                    .child(icon("sparkles", 26.))
                    .child(muted(cx, format!("No matching {}", name.to_lowercase()))),
            );
        }
        let mut content = stack().child(header);
        if !matches!(name, "Settings" | "Conversations") {
            content = content.child(Input::new(&self.search))
        }
        if name == "Rules" {
            return div()
                .flex()
                .p_8()
                .gap_6()
                .child(
                    content
                        .w(px(408.))
                        .max_w(gpui_kit::relative(0.55))
                        .child(tabs)
                        .child(list),
                )
                .child(
                    detail
                        .id("rule-details")
                        .overflow_y_scroll()
                        .flex_1()
                        .border_l_1()
                        .border_color(line(cx))
                        .pl_6(),
                );
        }
        content.child(list)
    }
}
