use super::*;

impl Cairn {
    pub fn composer(&self, cx: &mut Cx) -> Div {
        let mut controls = strip()
            .child(action_icon(
                cx,
                "attach",
                "plus",
                "Attach files",
                Self::attach,
            ))
            .child(
                strip()
                    .id("model-picker")
                    .cursor_pointer()
                    .rounded_full()
                    .bg(color(cx, CANVAS, 0x22222b))
                    .px_3()
                    .py_2()
                    .text_size(px(12.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .on_click(cx.listener(|s, _, _, c| {
                        s.toggle_models(c);
                        c.notify()
                    }))
                    .child(icon("bot", 16.))
                    .child(div().max_w(px(174.)).truncate().child(self.model(cx)))
                    .child(icon("chevron-down", 12.)),
            );
        if self.page == Page::New {
            let project = rows(&self.data["projects"])
                .iter()
                .find(|p| p["id"] == self.project)
                .map(|p| text(&p["name"]))
                .unwrap_or("Project");
            controls = controls.child(
                strip()
                    .id("choose")
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_lg()
                    .text_color(subtle(cx))
                    .on_click(cx.listener(|s, _, _, c| {
                        s.choosing = !s.choosing;
                        c.notify()
                    }))
                    .child(icon("folder-git-2", 15.))
                    .child(div().truncate().child(project.to_owned()))
                    .child(icon("chevron-down", 12.)),
            )
        }
        let ready = !self.draft.read(cx).value().trim().is_empty() || !self.files.is_empty();
        let mut content = stack()
            .w_full()
            .max_w(px(780.))
            .flex_shrink_0()
            .gap_1()
            .border_1()
            .border_color(line(cx))
            .rounded(px(26.))
            .bg(surface(cx))
            .px_3()
            .py_2();
        if self.model_open {
            content = content.child(self.model_choices(cx))
        }
        if self.suggestions.is_some() {
            content = content.child(self.skill_choices(cx))
        }
        if !self.files.is_empty() {
            let mut files = row();
            for (i, file) in self.files.iter().enumerate() {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                files = files.child(button(
                    cx,
                    format!("file-{i}"),
                    format!("× {name}"),
                    false,
                    move |s, _, _| {
                        if !s.busy && i < s.files.len() {
                            s.files.remove(i);
                        }
                    },
                ));
            }
            content = content.child(files);
        }
        let primary = color(cx, NAV, 0x2f6ec7);
        controls = controls.child(div().flex_1());
        if self.page != Page::New {
            controls = controls.child(action_icon(
                cx,
                "queue",
                "clock",
                "Queue after this turn",
                |s, w, c| s.send("queue", w, c),
            ))
        }
        controls = controls.child(
            action_icon(cx, "send", "arrow-up", "Send", |s, w, c| {
                s.send("steer", w, c)
            })
            .size(px(40.))
            .rounded_full()
            .bg(if ready {
                primary
            } else {
                color(cx, 0xf1f1f1, 0x292934)
            })
            .text_color(if ready {
                rgb(0xffffff)
            } else {
                color(cx, 0xbfbfc6, 0x9d9bab)
            }),
        );
        content
            .child(
                Textarea::new(&self.draft)
                    .appearance(false)
                    .bordered(false)
                    .h(px(63.)),
            )
            .child(controls)
    }

    fn model(&self, _: &App) -> String {
        let mut label = if self.selection.model.is_empty() {
            "Default model".to_owned()
        } else {
            self.selection.model.clone()
        };
        if !self.selection.effort.is_empty() {
            label.push_str(&format!(" · {}", self.selection.effort))
        }
        if self.plan {
            label.push_str(" · Plan")
        }
        label
    }

    pub fn new_chat(&self, cx: &mut Cx) -> Div {
        let selected = rows(&self.data["agents"])
            .iter()
            .find(|a| a["id"] == self.agent)
            .map(|a| text(&a["name"]))
            .unwrap_or("Select agent");
        let header = strip()
            .h(px(72.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line(cx))
            .child(
                div()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_size(px(14.))
                    .child("New conversation"),
            )
            .child(div().flex_1())
            .child(
                strip()
                    .id("agent")
                    .cursor_pointer()
                    .child(avatar(selected, 27.))
                    .child(selected.to_owned())
                    .child(icon("chevron-down", 14.))
                    .on_click(cx.listener(|s, _, _, c| {
                        s.choosing = !s.choosing;
                        c.notify()
                    })),
            );
        let mut center = stack()
            .items_center()
            .justify_center()
            .gap_7()
            .flex_1()
            .min_h_0()
            .w_full();
        if self.choosing {
            center = center.child(
                self.pickers(cx)
                    .max_w(px(780.))
                    .w_full()
                    .id("pickers")
                    .overflow_y_scroll(),
            )
        } else {
            let mut ideas = row().justify_center();
            for idea in [
                "Explore this project",
                "Review recent changes",
                "Help me build…",
            ] {
                ideas = ideas.child(
                    button(cx, idea, idea, false, move |s, w, c| {
                        s.draft.update(c, |draft, c| {
                            let existing = draft.value();
                            let prefix = if existing.is_empty() {
                                String::new()
                            } else {
                                format!("{existing}\n")
                            };
                            draft.set_value(format!("{prefix}{idea} "), w, c);
                            let end = draft.value().len();
                            draft.set_selected_range(end..end, c);
                            draft.focus(w, c);
                        })
                    })
                    .rounded_full()
                    .px_4()
                    .py_3()
                    .text_color(subtle(cx))
                    .font_weight(gpui_kit::FontWeight::NORMAL),
                );
            }
            center = center.child(title("What are we building?")).child(ideas)
        }
        stack()
            .px_6()
            .pb_5()
            .items_center()
            .child(header.w_full())
            .child(center)
            .child(self.composer(cx))
    }
}
