use super::*;
use gpui_kit::{FontWeight, SharedString, Stateful, component::Icon, component::tooltip::Tooltip};
use std::borrow::Cow;

pub fn fonts(cx: &mut App) {
    macro_rules! fonts {
        ($($face:literal),*) => {
            vec![$(Cow::Borrowed(&include_bytes!(concat!("../../android/app/src/main/res/font/cairn_",$face,".ttf"))[..])),*]
        }
    }
    cx.text_system()
        .add_fonts(fonts!(
            "body_400",
            "body_500",
            "body_600",
            "body_700",
            "heading_600",
            "heading_700"
        ))
        .expect("Cairn fonts");
}

pub fn line(cx: &App) -> gpui_kit::Rgba {
    color(cx, 0xe3dfd5, 0x2a2a35)
}

pub fn surface(cx: &App) -> gpui_kit::Rgba {
    color(cx, 0xffffff, 0x17171e)
}

pub fn subtle(cx: &App) -> gpui_kit::Rgba {
    color(cx, MUTED, 0x9d9bab)
}

pub fn hover(cx: &App) -> gpui_kit::Rgba {
    color(cx, 0xefece4, 0x22222c)
}

pub fn strip() -> Div {
    div().flex().items_center().gap_2().min_w_0()
}

pub fn icon(name: &'static str, side: f32) -> impl IntoElement {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .size(px(side))
        .flex_shrink_0()
}

pub fn action_icon(
    cx: &mut Cx,
    key: impl Into<String>,
    name: &'static str,
    hint: &'static str,
    action: impl Fn(&mut Cairn, &mut Window, &mut Cx) + 'static,
) -> Stateful<Div> {
    let highlight = hover(cx);
    strip()
        .id(SharedString::from(key.into()))
        .size(px(31.))
        .justify_center()
        .rounded_lg()
        .text_color(subtle(cx))
        .cursor_pointer()
        .hover(move |s| s.bg(highlight))
        .tooltip(move |w, c| Tooltip::new(hint).build(w, c))
        .on_click(cx.listener(move |s, _, w, c| {
            action(s, w, c);
            c.notify()
        }))
        .child(icon(name, 16.))
}

pub fn title(value: &'static str) -> Div {
    heading(value).text_size(px(29.)).line_height(px(38.))
}

fn shortcut(cx: &App, key: &'static str) -> Div {
    div()
        .px_1()
        .py(px(1.))
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .rounded(px(5.))
        .border_1()
        .border_color(line(cx))
        .bg(surface(cx))
        .child(key)
}

pub fn avatar(agent: &str, side: f32) -> Div {
    let initial = agent
        .chars()
        .next()
        .unwrap_or('C')
        .to_uppercase()
        .to_string();
    let palette = [
        0x14365a, 0xd9542f, 0xb23f8c, 0x12806f, 0x8a5a12, 0x3f7fbf, 0x7a4fd1, 0x5e6b2e,
    ];
    let hash = agent.encode_utf16().fold(0_i32, |hash, c| {
        hash.wrapping_mul(31).wrapping_add(i32::from(c))
    });
    let index = hash.rem_euclid(palette.len() as i32) as usize;
    strip()
        .justify_center()
        .size(px(side))
        .flex_shrink_0()
        .rounded(px(side * 0.3))
        .bg(rgb(palette[index]))
        .text_color(rgb(0xffffff))
        .font_weight(FontWeight::BOLD)
        .text_size(px(side * 0.42))
        .child(initial)
}

pub fn new_button(cx: &mut Cx, key: &'static str) -> Stateful<Div> {
    let brand = color(cx, NAV, 0x8db8e8);
    let highlighted = color(cx, 0x204b78, 0xa4c9ee);
    strip()
        .id(key)
        .px_3()
        .h(px(38.))
        .rounded(px(10.))
        .bg(brand)
        .text_color(color(cx, 0xffffff, 0x0f0f14))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |s| s.bg(highlighted))
        .on_click(cx.listener(|s, _, w, c| s.page(Page::New, w, c)))
        .child(icon("plus", 16.))
        .child("New conversation")
}

impl Cairn {
    fn settings_page(&self) -> bool {
        let page = if self.page == Page::Form {
            &self.previous
        } else {
            &self.page
        };
        matches!(page, Page::Account | Page::Section(_)) && !matches!(page, Page::Section("Rules"))
    }

    fn link(
        &self,
        cx: &mut Cx,
        name: &'static str,
        symbol: &'static str,
        page: Page,
    ) -> Stateful<Div> {
        let active = self.page == page || (self.page == Page::Form && self.previous == page);
        let highlight = hover(cx);
        strip()
            .id(name)
            .rounded_lg()
            .h(px(31.))
            .px_2()
            .cursor_pointer()
            .text_color(subtle(cx))
            .font_weight(FontWeight::MEDIUM)
            .when(active, |s| {
                s.bg(surface(cx))
                    .text_color(color(cx, INK, 0xf3f2f7))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .hover(move |s| s.bg(highlight))
            .on_click(cx.listener(move |s, _, w, c| s.page(page.clone(), w, c)))
            .child(icon(symbol, 15.))
            .child(name)
    }

    fn settings_links(&self, cx: &mut Cx) -> Div {
        let mut items = stack().gap_1().p_3();
        if !self.api.installation.is_empty() {
            items = items.child(self.link(cx, "Back to Cairn", "arrow-left", Page::Fil));
        }
        items = items.child(heading("Settings").m_2());
        if !self.api.installation.is_empty() {
            for (name, symbol, section, owner) in [
                ("Agents", "bot", "Agents", true),
                ("Projects", "folder-git-2", "Projects", false),
                ("Skills", "file-text", "Skills", false),
                ("Coding agents", "square-terminal", "Coding agents", true),
                ("Integrations", "plug", "Plugins", true),
                ("MCP", "cable", "MCP", true),
                ("Nodes", "computer", "Nodes", true),
                ("Conversations", "messages-square", "Conversations", false),
                ("Installation", "settings-2", "Settings", false),
            ] {
                if name == "Agents" || name == "Installation" {
                    items = items.child(
                        muted(
                            cx,
                            if name == "Agents" {
                                "WORKSPACE"
                            } else {
                                "INSTALLATION"
                            },
                        )
                        .px_2()
                        .mt_4()
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD),
                    )
                }
                if !owner || self.owner() {
                    items = items.child(self.link(cx, name, symbol, Page::Section(section)))
                }
            }
        }
        items
            .child(
                muted(cx, "YOU")
                    .px_2()
                    .mt_4()
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD),
            )
            .child(self.link(cx, "Account", "user-round", Page::Account))
            .child(
                strip()
                    .mt_4()
                    .child(action_icon(
                        cx,
                        "refresh",
                        "rotate-cw",
                        "Refresh",
                        |s, w, c| s.refresh(w, c, false),
                    ))
                    .child(button(cx, "logout", "Sign out", false, |s, w, c| {
                        s.request(
                            w,
                            c,
                            |api| api.post("/account/logout", json!({})),
                            |s, _, w, c| {
                                s.forget(c);
                                s.reset(w, c)
                            },
                        )
                    })),
            )
    }

    fn workspace_links(&self, cx: &mut Cx) -> Div {
        let mut links = stack().gap_1().px(px(10.)).pt_4().flex_1().min_h_0();
        let installation = rows(&self.session["installations"])
            .iter()
            .find(|i| i["id"] == self.api.installation);
        let name = installation.map(|i| text(&i["name"])).unwrap_or("Cairn");
        let online = installation.is_some_and(|i| i["online"] == true);
        let highlight = hover(cx);
        links = links
            .child(
                strip()
                    .id("workspace")
                    .p_1()
                    .mb_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .hover(move |s| s.bg(highlight))
                    .on_click(cx.listener(|s, _, w, c| s.page(Page::Account, w, c)))
                    .child(logo())
                    .child(
                        stack()
                            .flex_1()
                            .min_w_0()
                            .gap_0()
                            .child(
                                strip()
                                    .gap_1()
                                    .font_weight(FontWeight::BOLD)
                                    .text_size(px(14.))
                                    .child(div().truncate().child(name.to_owned()))
                                    .child(icon("chevron-down", 13.)),
                            )
                            .child(
                                strip()
                                    .gap_1()
                                    .child(div().size(px(6.)).rounded_full().bg(rgb(if online {
                                        0x12806f
                                    } else {
                                        MUTED
                                    })))
                                    .child(
                                        muted(
                                            cx,
                                            match &self.live {
                                                Some(live) if live.connected && live.direct => {
                                                    "Online  ·  Direct"
                                                }
                                                Some(live) if live.connected => "Online  ·  Relay",
                                                _ if online => "Connecting…",
                                                _ => "Offline",
                                            },
                                        )
                                        .text_size(px(12.)),
                                    ),
                            ),
                    ),
            )
            .child(
                new_button(cx, "compose")
                    .mb_1()
                    .child(div().flex_1())
                    .child(div().text_size(px(10.)).child("Ctrl N")),
            )
            .child(
                strip()
                    .id("search")
                    .px_2()
                    .h(px(29.))
                    .rounded_lg()
                    .text_color(subtle(cx))
                    .cursor_pointer()
                    .hover(move |s| s.bg(highlight))
                    .on_click(cx.listener(|s, _, w, c| s.search_fil(w, c)))
                    .child(icon("search", 16.))
                    .child("Search")
                    .child(div().flex_1())
                    .child(shortcut(cx, "Ctrl K")),
            )
            .child(self.link(cx, "Rules", "zap", Page::Section("Rules")))
            .child(div().mx_1().mt_2().h(px(1.)).bg(line(cx)))
            .child(
                strip()
                    .pl_2()
                    .child(
                        muted(cx, "FIL")
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(div().flex_1())
                    .child(action_icon(
                        cx,
                        "filter",
                        "search",
                        "Filter conversations",
                        |s, w, c| s.search_fil(w, c),
                    )),
            );
        if self.filtering {
            links = links.child(Input::new(&self.filter)).child(
                strip()
                    .child(button(cx, "unread", "Unread", self.unread, |s, _, _| {
                        s.unread = !s.unread
                    }))
                    .child(action_icon(
                        cx,
                        "close-filter",
                        "x",
                        "Clear filter",
                        |s, w, c| {
                            s.filtering = false;
                            s.unread = false;
                            s.filter.update(c, |f, c| f.set_value("", w, c))
                        },
                    )),
            )
        }
        links.child(self.conversations(cx))
    }

    pub fn search_fil(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.settings_page() {
            self.page(Page::Fil, w, cx)
        }
        self.filtering = true;
        self.filter.update(cx, |field, c| field.focus(w, c));
        cx.notify();
    }

    pub fn nav(&self, cx: &mut Cx) -> Div {
        let settings = self.settings_page();
        let mut nav = stack()
            .gap_0()
            .w(px(272.))
            .flex_shrink_0()
            .bg(color(cx, 0xf9f8f4, 0x131319))
            .border_r_1()
            .border_color(line(cx));
        nav = if settings {
            nav.child(
                div()
                    .id("settings-links")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(self.settings_links(cx)),
            )
        } else {
            nav.child(self.workspace_links(cx))
        };
        let email = text(&self.session["account"]["email"]);
        let theme = match self.appearance {
            None => "monitor",
            Some(ThemeMode::Light) => "sun",
            Some(ThemeMode::Dark) => "moon",
        };
        nav.child(
            strip()
                .border_t_1()
                .border_color(line(cx))
                .p_3()
                .gap_1()
                .child(
                    strip()
                        .id("account-link")
                        .cursor_pointer()
                        .flex_1()
                        .min_w_0()
                        .on_click(cx.listener(|s, _, w, c| s.page(Page::Account, w, c)))
                        .child(avatar(email, 31.))
                        .child(div().truncate().text_size(px(12.)).child(email.to_owned())),
                )
                .child(action_icon(
                    cx,
                    "theme",
                    theme,
                    "Change appearance",
                    Self::cycle_theme,
                ))
                .child(action_icon(
                    cx,
                    "settings",
                    "settings",
                    "Settings",
                    |s, w, c| s.page(Page::Account, w, c),
                )),
        )
    }
}
