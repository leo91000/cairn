use super::*;
use catalog::label;
use workspace::pretty;

pub struct Draft {
    pub message: Entity<TextareaState>,
    pub files: Vec<PathBuf>,
    pub plan: bool,
    pub selection: models::Selection,
    pub pending: Option<Submission>,
}

// A retry after an interrupted response has to carry exactly the same message
// and attachment identities. Editing the pending request starts a new send.
#[derive(Clone, PartialEq)]
pub struct Submission {
    body: V,
    files: Vec<(String, PathBuf)>,
}

impl Submission {
    fn prepare(previous: Option<&Self>, mut body: V, paths: &[PathBuf]) -> Self {
        let files = if let Some(previous) = previous
            && previous.files.iter().map(|(_, path)| path).eq(paths)
        {
            previous.files.clone()
        } else {
            paths.iter().map(|path| (id(), path.clone())).collect()
        };
        body["attachmentIds"] = V::Array(files.iter().map(|(key, _)| json!(key)).collect());
        if let Some(previous) = previous {
            body["id"] = previous.body["id"].clone();
            if previous.body == body {
                return previous.clone();
            }
        }
        body["id"] = id().into();
        Self { body, files }
    }
}

impl Draft {
    pub fn new(w: &mut Window, cx: &mut Cx) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(3)
                .placeholder("Message your agent… Type $ for skills")
        });
        cx.subscribe(&message, |s, _, _: &InputEvent, c| {
            s.suggest(c);
            c.notify()
        })
        .detach();
        Self {
            message,
            files: vec![],
            plan: false,
            pending: None,
            selection: Default::default(),
        }
    }
}

impl Cairn {
    pub fn pickers(&self, cx: &mut Cx) -> Div {
        let mut agents = row();
        for agent in rows(&self.data["agents"]) {
            if !rows(&self.data["usable"]).contains(&agent["id"]) {
                continue;
            }
            let key = text(&agent["id"]).to_owned();
            agents = agents.child(button(
                cx,
                key.clone(),
                text(&agent["name"]),
                key == self.agent,
                move |s, _, _| {
                    s.suggestions = None;
                    s.agent = key.clone();
                    s.selection = Default::default();
                },
            ));
        }
        let mut projects = row().child(button(
            cx,
            "none",
            "No project",
            self.project.is_empty(),
            |s, _, _| {
                s.suggestions = None;
                s.project.clear()
            },
        ));
        for project in rows(&self.data["projects"]) {
            let key = text(&project["id"]).to_owned();
            projects = projects.child(button(
                cx,
                key.clone(),
                text(&project["name"]),
                key == self.project,
                move |s, _, _| {
                    s.suggestions = None;
                    s.project = key.clone()
                },
            ))
        }
        card(cx)
            .child(heading("Agent"))
            .child(agents)
            .child(heading("Project"))
            .child(projects)
            .child(
                row()
                    .child(button(cx, "done", "Done", true, |s, _, _| {
                        s.choosing = false
                    }))
                    .child(button(
                        cx,
                        "create",
                        "Create without sending",
                        false,
                        |s, w, c| s.create(false, w, c),
                    )),
            )
    }

    fn create(&mut self, send: bool, w: &mut Window, cx: &mut Cx) {
        if self.agent.is_empty() || !rows(&self.data["usable"]).contains(&json!(self.agent)) {
            self.error = "Select an agent first.".into();
            return;
        }
        let provider = self.model_provider().to_owned();
        let body = json!({
            "agentId": self.agent,
            "projectId": (!self.project.is_empty()).then_some(&self.project),
        });
        self.request(
            w,
            cx,
            move |api| api.post("/chats", body),
            move |s, reply, w, c| {
                let key = text(&reply["id"]).to_owned();
                if key.is_empty() {
                    s.error = "Missing conversation id".into();
                    return;
                }
                if send {
                    s.selection.provider = provider;
                }
                s.open_created(key, reply, send, w, c);
            },
        )
    }

    pub fn send(&mut self, mode: &str, w: &mut Window, cx: &mut Cx) {
        let message = self.draft.read(cx).value().to_string();
        if message.trim().is_empty() && self.files.is_empty() {
            return;
        }
        if self.busy {
            return;
        }
        if self.plan && (!self.plan_enabled || self.model_provider() == "opencode") {
            self.error =
                "Plan is unavailable. Switch to a compatible coding agent or turn Plan off.".into();
            return;
        }
        if self.page == Page::New {
            self.create(true, w, cx);
            return;
        }
        let Page::Chat(chat) = self.page.clone() else {
            return;
        };

        let body = json!({
            "text": message,
            "mode": self.selection.delivery_mode(mode, &self.data, self.plan),
            "model": self.selection.model,
            "reasoning": self.selection.effort,
            "speed": self.selection.speed,
            "provider": self.model_provider(),
            "plan": self.plan,
        });
        let submission = Submission::prepare(self.pending.as_ref(), body, &self.files);
        self.pending = Some(submission.clone());
        self.request(
            w,
            cx,
            move |api| {
                api.upload(&chat, &submission.files)?;
                api.post(&format!("/chats/{chat}/messages"), submission.body)
            },
            move |s, _, w, c| {
                if s.draft.read(c).value() == message {
                    s.clear_draft(w, c)
                } else {
                    s.pending = None;
                    s.files.clear()
                }
                if !s.follow {
                    s.follow = true;
                    s.subscribe(w, c)
                }
                s.refresh(w, c, false);
            },
        );
    }

    pub fn attach(&mut self, _: &mut Window, cx: &mut Cx) {
        let selected = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        let generation = self.generation;
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(files))) = selected.await {
                let _ = view.update(cx, |s, cx| {
                    if s.generation == generation && !s.busy {
                        s.files.extend(files);
                        cx.notify()
                    }
                });
            }
        })
        .detach()
    }

    pub fn save(&mut self, path: String, name: &str, w: &mut Window, cx: &mut Cx) {
        let Some(dirs) = directories::UserDirs::new() else {
            return;
        };
        let suggested = std::path::Path::new(name)
            .file_name()
            .and_then(|n| n.to_str());
        let target =
            cx.prompt_for_new_path(dirs.download_dir().unwrap_or(dirs.home_dir()), suggested);
        let generation = self.generation;
        cx.spawn_in(w, async move |view, cx| {
            if let Ok(Ok(Some(file))) = target.await {
                let _ = view.update_in(cx, |s, w, cx| {
                    if s.generation == generation && !s.busy {
                        s.request(
                            w,
                            cx,
                            move |api| api.download(&path, file),
                            |s, (), _, _| s.status = "Download complete".into(),
                        )
                    }
                });
            }
        })
        .detach()
    }

    fn action(&mut self, name: &'static str, body: V, w: &mut Window, cx: &mut Cx) {
        self.request(
            w,
            cx,
            move |api| api.run(catalog::route(name), &body),
            move |s, response, w, c| {
                if name == "forkChat" {
                    s.page(Page::Chat(text(&response["id"]).into()), w, c)
                } else {
                    s.refresh(w, c, false)
                }
            },
        )
    }

    fn tools(&self, chat: &str, cx: &mut Cx) -> Div {
        let info = &self.data["chat"];
        let mut actions = row();
        for (name, title, body) in [
            (
                "setChatPaused",
                if info["paused"] == true {
                    "Unpause"
                } else {
                    "Pause"
                },
                json!({"chatId":chat,"paused":info["paused"]!=true}),
            ),
            ("stopChat", "Stop", json!({"chatId":chat})),
            ("resumeChat", "Resume", json!({"chatId":chat})),
            ("compactChat", "Compact", json!({"chatId":chat})),
            ("forkChat", "Fork", json!({"chatId":chat,"requestId":id()})),
            (
                "markRead",
                "Mark read",
                json!({
                    "items": [{
                        "target": {"kind":"chat","chatId":chat},
                        "finishedAt":info["readAt"].as_u64().or(info["finishedAt"].as_u64()),
                        "snoozedUntil":info["snoozedUntil"],
                    }]
                }),
            ),
        ] {
            let running = matches!(text(&info["status"]), "running" | "queued" | "waiting");
            if (name == "stopChat" && !running)
                || (name == "resumeChat" && running)
                || (name == "markRead" && info["unread"] != true)
            {
                continue;
            }
            actions = actions.child(button(cx, name, title, false, move |s, w, c| {
                s.action(name, body.clone(), w, c)
            }))
        }
        actions = actions.child(button(
            cx,
            "activity",
            "Activity",
            self.activity,
            |s, _, _| s.activity = !s.activity,
        ));
        if let Some(finished) = info["readAt"].as_u64().or(info["finishedAt"].as_u64()) {
            let snoozed = info["snoozedUntil"].is_number();
            let key = chat.to_owned();
            actions = actions.child(button(
                cx,
                "snooze",
                if snoozed { "Restore" } else { "Snooze 1h" },
                false,
                move |s, w, c| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64;
                    let action = if snoozed {
                        json!({"kind":"restore"})
                    } else {
                        json!({"kind":"snooze","finishedAt":finished,"until":now+3600000})
                    };
                    s.action("snoozeChat", json!({"chatId":key,"action":action}), w, c)
                },
            ));
        }
        let key = chat.to_owned();
        if self.owner() {
            actions = actions.child(button(cx, "live", "Live", false, move |s, w, c| {
                let path = format!("/chats/{key}/live");
                let body = json!({"chatId":key,"action":"list"});
                s.request(
                    w,
                    c,
                    move |api| api.post(&path, body),
                    |s, result, _, _| {
                        s.result = result;
                        s.scroll.scroll_to_item(0)
                    },
                )
            }));
        }
        actions.child(button(
            cx,
            "follow",
            if self.follow { "Following" } else { "Follow" },
            self.follow,
            |s, w, c| {
                s.follow = !s.follow;
                s.subscribe(w, c);
                if s.follow {
                    s.scroll.scroll_to_bottom()
                }
            },
        ))
    }

    fn options(&self, chat: &str, cx: &mut Cx) -> Div {
        let mut options = row();
        let info = &self.data["chat"];
        for r in catalog::routes()
            .iter()
            .filter(|r| catalog::group(r) == "Conversations" && r["name"] != "createChat")
        {
            let name = text(&r["name"]);
            let context = json!({
                "chatId": chat,
                "revision": info["revision"],
                "title": info["title"],
                "before": self.data["oldest"],
                "history": self.data["history"],
            });
            options = options.child(button(
                cx,
                format!("opt-{name}"),
                label(name),
                false,
                move |s, w, c| s.contract(name, context.clone(), w, c),
            ))
        }
        options
    }

    fn live(&self, chat: &str, cx: &mut Cx) -> Div {
        let mut list = card(cx).child("Live sessions");
        if rows(&self.result["sessions"]).is_empty() {
            list = list.child(muted(cx, "No active sessions."))
        }
        for item in rows(&self.result["sessions"]) {
            let mut actions = row().child(text(&item["title"]).to_owned());
            for op in ["open", "stop", "share", "revoke"] {
                let path = format!("/chats/{chat}/live");
                let key = text(&item["id"]).to_owned();
                let body = json!({"chatId":chat,"id":key,"action":op});
                actions = actions.child(button(
                    cx,
                    format!("{key}-{op}"),
                    label(op),
                    false,
                    move |s, w, c| {
                        let path = path.clone();
                        let body = body.clone();
                        let key = key.clone();
                        s.request(
                            w,
                            c,
                            move |api| api.post(&path, body),
                            move |s, result, _, c| {
                                s.result = V::Null;
                                if let Ok(url) = url::Url::parse(text(&result["url"]))
                                    && url.scheme() == "https"
                                    && url
                                        .domain()
                                        .is_some_and(|host| host.starts_with(&format!("{key}.")))
                                {
                                    if op == "open" {
                                        let _ = open::that_detached(url.as_str());
                                    } else if op == "share" {
                                        c.write_to_clipboard(ClipboardItem::new_string(
                                            url.to_string(),
                                        ));
                                        s.status = "Shared link copied".into()
                                    }
                                }
                            },
                        )
                    },
                ))
            }
            list = list.child(actions)
        }
        list
    }

    fn timeline(&self, chat: &str, cx: &mut Cx) -> gpui_kit::Stateful<Div> {
        let mut list = stack()
            .id("timeline")
            .w_full()
            .max_w(px(780.))
            .px_4()
            .py_3()
            .gap_5()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        if self.result == "options" {
            list = list.child(
                card(cx)
                    .child(self.tools(chat, cx))
                    .child(self.options(chat, cx)),
            )
        }
        if self.result.is_object() {
            list = list.child(self.live(chat, cx))
        }
        if self.activity {
            for event in rows(&self.data["events"]) {
                let key = format!("event-{}", event["id"]);
                let opened = self.expanded == key;
                let mut activity = card(cx).child(
                    strip()
                        .child(icon("square-terminal", 15.))
                        .child(muted(cx, text(&event["type"])))
                        .child(div().flex_1())
                        .child(button(
                            cx,
                            key.clone(),
                            if opened { "Hide JSON" } else { "View JSON" },
                            false,
                            move |s, _, _| s.toggle(&key),
                        )),
                );
                if !text(&event["text"]).is_empty() {
                    activity = activity.child(text(&event["text"]).to_owned())
                }
                if opened {
                    activity = activity.child(pretty(&event["payload"]))
                }
                list = list.child(activity)
            }
            return list;
        }
        if self.data["hasOlder"] == true {
            let input =
                json!({"chatId":chat,"before":self.data["oldest"],"history":self.data["history"]});
            list = list.child(button(
                cx,
                "older",
                "Read earlier messages",
                false,
                move |s, w, c| {
                    let input = input.clone();
                    s.request(
                        w,
                        c,
                        move |api| api.history(&input),
                        |s, result, w, c| {
                            if result["history"] != s.data["history"] {
                                return;
                            }
                            for field in ["entries", "events"] {
                                let mut seen = std::collections::HashSet::new();
                                let mut merged = rows(&s.data[field]).to_vec();
                                merged.extend_from_slice(rows(&result[field]));
                                merged.retain(|entry| seen.insert(entry["id"].clone()));
                                let order = if field == "entries" { "position" } else { "id" };
                                merged.sort_by_key(|v| v[order].as_u64());
                                s.data[field] = V::Array(merged);
                            }
                            for key in ["hasOlder", "oldest"] {
                                s.data[key] = result[key].clone()
                            }
                            s.follow = false;
                            s.subscribe(w, c);
                        },
                    )
                },
            ))
        }
        let inventory = rows(&self.data["artifacts"]);
        let mut displayed = std::collections::HashSet::new();
        for item in rows(&self.data["entries"]) {
            let content = &item["content"];
            let user = content["kind"] == "userMessage";
            let message = if content["kind"] == "notice" {
                let notice = &content["notice"];
                if notice["prominent"] != true {
                    continue;
                }
                format!(
                    "{}  {}",
                    label(text(&notice["code"])),
                    text(&notice["detail"])
                )
            } else {
                text(&content["text"]).to_owned()
            };
            let key = text(&item["id"]);
            let fork = json!({"chatId":chat,"eventId":item["source"],"requestId":id()});
            let mut controls = strip().gap_1();
            let inline = files::references(&message, chat, inventory);
            let copy = message.clone();
            let diagrams = media::diagrams(&message)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            controls = controls.child(action_icon(
                cx,
                format!("copy-{key}"),
                "copy",
                "Copy message",
                move |_, _, c| c.write_to_clipboard(ClipboardItem::new_string(copy.clone())),
            ));
            if content["kind"] != "notice" {
                controls = controls.child(action_icon(
                    cx,
                    format!("fork-{key}"),
                    "git-fork",
                    "Fork from here",
                    move |s, w, c| s.action("forkChat", fork.clone(), w, c),
                ))
            }
            let mut block = stack().group("message").gap_1().flex_shrink_0().w_full();
            if user {
                block = block.items_end().child(
                    div()
                        .max_w(gpui_kit::relative(0.86))
                        .rounded(px(20.))
                        .px_4()
                        .py_3()
                        .text_size(px(15.))
                        .line_height(px(23.))
                        .bg(color(cx, INK, 0x21354c))
                        .text_color(color(cx, 0xf4f2ec, 0xf3f2f7))
                        .child(message),
                );
            } else {
                block = block
                    .child(muted(cx, text(&self.data["chat"]["agentName"])).text_size(px(11.)))
                    .child(
                        gpui_kit::component::text::TextView::markdown(
                            gpui_kit::SharedString::from(format!("md-{key}")),
                            message,
                        )
                        .text_size(px(16.))
                        .line_height(px(26.))
                        .selectable(true)
                        .image_source(|_| gpui_kit::ImageSource::from("icons/image.svg"))
                        .on_link_click(|href, _, _, _| {
                            if let Ok(url) = url::Url::parse(href)
                                && matches!(url.scheme(), "https" | "http")
                                && url.username().is_empty()
                                && url.password().is_none()
                            {
                                let _ = open::that_detached(url.as_str());
                            }
                        }),
                    );
            }
            if !user {
                for file in inline {
                    if displayed.insert(text(&file["id"])) {
                        block = block.child(self.file_card(chat, file, cx))
                    }
                }
            }
            for (index, source) in diagrams.into_iter().enumerate() {
                let id = format!("diagram-{key}-{index}");
                if let Some((current, image)) = &self.diagram
                    && current == &id
                {
                    block = block.child(
                        gpui_kit::img(image.clone())
                            .object_fit(gpui_kit::ObjectFit::Contain)
                            .w_full()
                            .h(px(380.)),
                    );
                }
                block = block.child(row().child(button(
                    cx,
                    id.clone(),
                    "View diagram",
                    false,
                    move |s, w, c| {
                        let id = id.clone();
                        let source = source.clone();
                        s.request(
                            w,
                            c,
                            move |_| media::diagram(&source),
                            move |s, image, _, _| s.diagram = Some((id, image)),
                        )
                    },
                )));
            }
            block = block.child(
                controls
                    .opacity(0.)
                    .group_hover("message", |style| style.opacity(1.)),
            );
            for file in rows(&content["attachments"]) {
                let Ok(attachment) = catalog::segment(text(&file["id"])) else {
                    continue;
                };
                let path = format!("/chats/{chat}/attachments/{attachment}");
                let name = text(&file["name"]).to_owned();
                block = block.child(button(
                    cx,
                    format!("{key}-{path}"),
                    name.clone(),
                    false,
                    move |s, w, c| s.save(path.clone(), &name, w, c),
                ))
            }
            list = list.child(block)
        }
        for item in rows(&self.data["chat"]["messages"])
            .iter()
            .filter(|m| matches!(text(&m["status"]), "queued" | "sending"))
        {
            let attachments = rows(&item["attachments"])
                .iter()
                .map(|file| &file["id"])
                .collect::<Vec<_>>();
            let context = json!({
                "chatId": chat,
                "messageId": item["id"],
                "message": {
                    "text": item["text"],
                    "attachmentIds": attachments,
                    "mode": item["mode"],
                    "provider": item["provider"],
                    "model": item["model"],
                    "reasoning": item["reasoning"],
                    "speed": item["speed"],
                },
            });
            let mut buttons = row();
            for op in [
                "editChatMessage",
                "deleteChatMessage",
                "resolveChatDelivery",
            ] {
                let ctx = context.clone();
                buttons = buttons.child(button(
                    cx,
                    format!("{op}-{}", item["id"]),
                    label(op),
                    false,
                    move |s, w, c| s.contract(op, ctx.clone(), w, c),
                ))
            }
            list = list.child(
                card(cx)
                    .child(muted(cx, text(&item["status"])))
                    .child(text(&item["text"]).to_owned())
                    .child(buttons),
            )
        }
        for question in rows(&self.data["chat"]["questions"])
            .iter()
            .filter(|v| v["status"] == "pending")
        {
            let mut answers = json!({});
            let mut block = card(cx);
            for field in rows(&question["fields"]) {
                block = block.child(text(&field["title"]).to_owned());
                for option in rows(&field["options"]) {
                    block = block.child(muted(
                        cx,
                        format!("{}  ·  {}", text(&option["id"]), text(&option["label"])),
                    ))
                }
                answers[text(&field["id"])] = json!({"selected":[],"comment":""});
            }
            let question = question.clone();
            let payload = json!({"chatId":chat,"questionId":question["id"],"answer":{"id":id(),"answers":answers}});
            list = list.child(block.child(button(
                cx,
                format!("answer-{}", question["id"]),
                "Answer",
                true,
                move |s, w, c| {
                    s.contract("answerChatQuestion", payload.clone(), w, c);
                    s.params.question(&question, w, c)
                },
            )))
        }
        for question in rows(&self.data["chat"]["sideQuestions"]) {
            list = list.child(
                card(cx)
                    .child(text(&question["text"]).to_owned())
                    .child(muted(cx, text(&question["answer"]))),
            )
        }
        for file in inventory {
            if !displayed.contains(text(&file["id"])) {
                list = list.child(self.file_card(chat, file, cx))
            }
        }
        list
    }

    pub fn chat(&self, chat: &str, cx: &mut Cx) -> Div {
        let info = &self.data["chat"];
        let agent = text(&info["agentName"]);
        let project = text(&info["projectName"]);
        let mut header = strip()
            .w_full()
            .h(px(72.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line(cx))
            .gap_3()
            .child(avatar(agent, 36.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(text(&info["title"]).to_owned()),
            );
        if !project.is_empty() {
            header = header.child(
                strip()
                    .text_color(subtle(cx))
                    .text_size(px(12.))
                    .child(icon("folder-git-2", 14.))
                    .child(div().truncate().child(project.to_owned())),
            )
        }
        header = header.child(div().flex_1());
        if self.activity {
            header = header.child(button(
                cx,
                "close-activity",
                "Close activity",
                false,
                |s, _, _| s.activity = false,
            ))
        }
        if !self.follow {
            header = header.child(button(cx, "resume-follow", "Follow", false, |s, w, c| {
                s.follow = true;
                s.subscribe(w, c);
                s.scroll.scroll_to_bottom()
            }))
        }
        header = header
            .child(action_icon(
                cx,
                "history",
                "activity",
                "Activity",
                |s, _, _| {
                    s.activity = !s.activity;
                    s.result = V::Null
                },
            ))
            .child(action_icon(
                cx,
                "options",
                "ellipsis",
                "Conversation options",
                |s, _, _| {
                    s.activity = false;
                    if s.result.is_null() {
                        s.result = json!("options");
                        s.scroll.scroll_to_item(0)
                    } else {
                        s.result = V::Null;
                        s.scroll.scroll_to_bottom()
                    }
                },
            ));
        stack()
            .px_6()
            .pb_5()
            .items_center()
            .child(header)
            .child(self.timeline(chat, cx))
            .child(self.composer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_reuse_identifiers_only_for_unchanged_messages() {
        let files = [PathBuf::from("a")];
        let body = json!({"text":"first"});
        let first = Submission::prepare(None, body.clone(), &files);
        let retry = Submission::prepare(Some(&first), body, &files);
        assert!(first == retry);
        let edited = Submission::prepare(Some(&first), json!({"text":"second"}), &files);
        assert_ne!(first.body["id"], edited.body["id"]);
        assert_eq!(first.body["attachmentIds"], edited.body["attachmentIds"]);
    }
}
