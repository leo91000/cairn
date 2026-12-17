use super::*;
use gpui_kit::{FontWeight, Stateful};

const SECTIONS: [&str; 5] = ["Needs you", "Unread", "Running", "Waiting", "Recent"];

fn section(chat: &V, now: u64) -> usize {
    let status = text(&chat["status"]);
    let until = chat["snoozedUntil"].as_u64().unwrap_or_default();
    let at = chat["readAt"]
        .as_u64()
        .or(chat["finishedAt"].as_u64())
        .or(chat["updatedAt"].as_u64())
        .unwrap_or_default();
    let due = until > 0 && chat["unread"] == true && at >= until;
    let active = matches!(status, "running" | "queued");
    let blocked = chat["outcome"]["status"] == "blocked";
    let unread = chat["unread"] == true && (chat["requestedBy"].is_null() || blocked || due);
    if until > now && !due {
        return 3;
    }
    if chat["pendingQuestions"].as_u64().unwrap_or_default() > 0
        || matches!(status, "failed" | "interrupted")
        || (chat["paused"] == true && !text(&chat["error"]).is_empty())
        || (active && !chat["accountRequired"].is_null())
        || (blocked && unread)
    {
        return 0;
    }
    if due {
        return 1;
    }
    if chat["paused"] == true {
        return 4;
    }
    if !chat["suspendedByExclusive"].is_null() {
        return 2;
    }
    let wait = text(&chat["accountWaitReason"]);
    if active && (wait.starts_with("Usage exhausted.") || wait.starts_with("Waiting for a ")) {
        return 3;
    }
    if active {
        return 2;
    }
    if status == "succeeded" && !chat["wakeup"].is_null() {
        return 3;
    }
    if unread { 1 } else { 4 }
}

impl Cairn {
    pub fn conversations(&self, cx: &mut Cx) -> Stateful<Div> {
        let term = self.filter.read(cx).value().to_lowercase();
        let mut list = stack()
            .id("conversation-list")
            .gap_1()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let chats = rows(&self.chats)
            .iter()
            .filter(|chat| chat["lifecycle"].is_null() || chat["lifecycle"] == "active")
            .filter(|chat| {
                (!self.unread || chat["unread"] == true)
                    && (term.is_empty()
                        || ["title", "projectName", "agentName", "preview", "status"]
                            .iter()
                            .any(|k| text(&chat[*k]).to_lowercase().contains(&term)))
            })
            .collect::<Vec<_>>();
        let highlight = hover(cx);
        if chats.is_empty() {
            return list.child(
                muted(
                    cx,
                    if self.filtering {
                        "No matches"
                    } else {
                        "No conversations yet."
                    },
                )
                .text_center()
                .mt_10(),
            );
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut sections: [Vec<&V>; 5] = Default::default();
        for chat in chats {
            sections[section(chat, now)].push(chat)
        }
        for (index, mut chats) in sections.into_iter().enumerate() {
            if chats.is_empty() {
                continue;
            }
            if index == 3 {
                chats.sort_by_key(|chat| {
                    (
                        chat["wakeup"]["observation"].is_null(),
                        chat["wakeup"]["wakeAt"]
                            .as_u64()
                            .or(chat["snoozedUntil"].as_u64())
                            .unwrap_or(u64::MAX),
                    )
                });
            } else {
                chats.sort_by_key(|chat| {
                    std::cmp::Reverse(chat["updatedAt"].as_u64().unwrap_or_default())
                });
            }
            let closed = self.closed_sections[index] && !self.filtering;
            list = list.child(
                strip()
                    .id(("section", index))
                    .px_2()
                    .py_2()
                    .gap_1()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(subtle(cx))
                    .font_weight(FontWeight::SEMIBOLD)
                    .on_click(cx.listener(move |s, _, _, c| {
                        s.closed_sections[index] = !s.closed_sections[index];
                        c.notify()
                    }))
                    .child(icon(
                        if closed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        12.,
                    ))
                    .child(SECTIONS[index])
                    .child(
                        div()
                            .rounded_full()
                            .bg(highlight)
                            .px_1()
                            .text_size(px(10.))
                            .child(chats.len().to_string()),
                    ),
            );
            if closed {
                continue;
            }
            for chat in chats {
                let key = text(&chat["id"]).to_owned();
                let title = text(&chat["title"]);
                let name = if title.is_empty() {
                    "Untitled conversation"
                } else {
                    title
                };
                let agent = text(&chat["agentName"]);
                let project = text(&chat["projectName"]);
                let selected = matches!(&self.page,Page::Chat(active) if active==&key);
                let unread = chat["unread"] == true && !selected;
                let status = if chat["pendingQuestions"].as_u64().unwrap_or_default() > 0 {
                    "Question"
                } else if chat["paused"] == true {
                    "Paused"
                } else if chat["outcome"]["status"] == "blocked" {
                    "Blocked"
                } else if index == 3 && chat["snoozedUntil"].is_number() {
                    "Snoozed"
                } else {
                    text(&chat["status"])
                };
                let dot = match status {
                    "running" | "queued" => 0x397ec6,
                    "failed" => 0xe2512f,
                    _ => 0x12806f,
                };
                let item = strip()
                    .id(gpui_kit::SharedString::from(format!("recent-{key}")))
                    .px_2()
                    .py_2()
                    .rounded_lg()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .when(selected, |s| s.bg(highlight))
                    .hover(move |s| s.bg(highlight))
                    .child(div().w(px(7.)).when(unread || status == "running", |s| {
                        s.h(px(7.)).bg(rgb(dot)).rounded_full()
                    }))
                    .child(avatar(agent, 26.))
                    .child(
                        stack()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(if unread {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .child(name.to_owned()),
                            )
                            .child(
                                strip()
                                    .gap_1()
                                    .text_size(px(11.))
                                    .text_color(subtle(cx))
                                    .child(icon("bot", 13.))
                                    .child(div().truncate().child(
                                        if project.is_empty() { agent } else { project }.to_owned(),
                                    )),
                            ),
                    )
                    .child(muted(cx, status).text_size(px(10.)));
                list =
                    list.child(item.on_click(
                        cx.listener(move |s, _, w, c| s.page(Page::Chat(key.clone()), w, c)),
                    ))
            }
        }
        list
    }

    pub fn fil(&self, cx: &mut Cx) -> Div {
        stack()
            .items_center()
            .justify_center()
            .gap_5()
            .child(title("Pick up where your agents are."))
            .child(muted(
                cx,
                "Open anything from the Fil, or start a new conversation.",
            ))
            .child(new_button(cx, "start").rounded_full().h(px(44.)).px_5())
            .child(
                muted(cx, "Ctrl K   Search     ·     Ctrl N   New conversation").text_size(px(12.)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminders_and_delegations_match_the_fil() {
        let mut chat = json!({"status":"succeeded","unread":true,"readAt":10});
        assert_eq!(SECTIONS[section(&chat, 12)], "Unread");
        chat["requestedBy"] = json!({"chatId":"other"});
        assert_eq!(SECTIONS[section(&chat, 12)], "Recent");
        chat["pendingQuestions"] = json!(1);
        assert_eq!(SECTIONS[section(&chat, 12)], "Needs you");
        chat["snoozedUntil"] = json!(14);
        assert_eq!(SECTIONS[section(&chat, 12)], "Waiting");
        chat["readAt"] = json!(15);
        assert_eq!(SECTIONS[section(&chat, 16)], "Needs you");
    }
}
