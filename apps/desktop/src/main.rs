#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod api;
mod catalog;
mod chat;
mod composer;
mod device;
mod direct;
mod fil;
mod files;
mod form;
mod grants;
mod live;
mod media;
mod model_menu;
mod models;
mod origin;
mod passkeys;
mod picker;
mod rules;
mod shell;
mod workspace;

use shell::*;

use api::{Api, Result, id, rows, text};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, Div, Entity, Focusable, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use serde_json::{Value as V, json};
use std::{path::PathBuf, time::Duration};

type Cx<'a> = Context<'a, Cairn>;

const NAV: u32 = 0x14365a;
const INK: u32 = 0x16151d;
const MUTED: u32 = 0x656271;
const CANVAS: u32 = 0xf4f2ec;
const ACCENT: u32 = 0x2062b0;

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn stack() -> Div {
    div().flex().flex_col().gap_3()
}

fn color(cx: &App, light: u32, dark: u32) -> gpui_kit::Rgba {
    rgb(if Theme::global(cx).is_dark() {
        dark
    } else {
        light
    })
}

fn card(cx: &App) -> Div {
    stack()
        .bg(surface(cx))
        .rounded_xl()
        .border_1()
        .border_color(line(cx))
        .p_4()
        .flex_shrink_0()
}

fn logo() -> impl IntoElement {
    static ICON: std::sync::LazyLock<std::sync::Arc<gpui_kit::Image>> =
        std::sync::LazyLock::new(|| {
            gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Png,
                include_bytes!("../../web/public/icons/icon-192.png").to_vec(),
            )
            .into()
        });
    gpui_kit::img(ICON.clone()).size(px(32.))
}

fn heading(title: impl Into<String>) -> Div {
    div()
        .text_size(px(18.))
        .font_family("Manrope ExtraLight")
        .font_weight(gpui_kit::FontWeight::BOLD)
        .child(title.into())
}

fn muted(cx: &App, value: impl Into<String>) -> Div {
    div()
        .text_color(color(cx, MUTED, 0x9d9bab))
        .text_size(px(13.))
        .child(value.into())
}

fn button(
    cx: &mut Cx,
    key: impl Into<String>,
    title: impl Into<String>,
    primary: bool,
    action: impl Fn(&mut Cairn, &mut Window, &mut Cx) + 'static,
) -> gpui_kit::Stateful<Div> {
    let (background, foreground, hover) = if primary {
        (
            color(cx, NAV, 0x2f6ec7),
            rgb(0xffffff),
            color(cx, ACCENT, 0x316fb0),
        )
    } else {
        (surface(cx), color(cx, INK, 0xf3f2f7), shell::hover(cx))
    };
    div()
        .id(gpui_kit::SharedString::from(key.into()))
        .rounded_lg()
        .px_3()
        .py_2()
        .text_size(px(13.))
        .border_1()
        .border_color(if primary { background } else { line(cx) })
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_size(px(12.))
        .bg(background)
        .text_color(foreground)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(move |this, _, w, cx| {
            action(this, w, cx);
            cx.notify()
        }))
        .child(title.into())
}

fn input(window: &mut Window, cx: &mut Cx, hint: &'static str) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder(hint))
}

#[derive(Clone, PartialEq)]
enum Page {
    Login,
    Account,
    Fil,
    New,
    Chat(String),
    Section(&'static str),
    Form,
}

impl Page {
    fn draft_key(&self) -> Option<String> {
        match self {
            Self::New => Some(String::new()),
            Self::Chat(id) => Some(id.clone()),
            _ => None,
        }
    }
}

struct Cairn {
    api: Api,
    alerts: device::Alerts,
    live: Option<live::Subscription>,
    stream_version: u64,
    session: V,
    options: V,
    preview: Option<(String, files::Preview)>,
    diagram: Option<(String, std::sync::Arc<gpui_kit::Image>)>,
    ceremony: Option<passkeys::Ceremony>,
    challenge: String,
    page: Page,
    busy: bool,
    refreshing: bool,
    request_id: u64,
    appearance: Option<ThemeMode>,
    generation: u64,
    error: String,
    status: String,
    email: Entity<InputState>,
    code: Entity<InputState>,
    search: Entity<InputState>,
    editor: Entity<TextareaState>,
    draft: Entity<TextareaState>,
    pending: Option<chat::Submission>,
    drafts: std::collections::HashMap<String, chat::Draft>,
    scroll: gpui_kit::ScrollHandle,
    follow: bool,
    files: Vec<PathBuf>,
    agent: String,
    project: String,
    plan: bool,
    selection: models::Selection,
    picker: models::Picker,
    plan_enabled: bool,
    suggestions: Option<std::collections::BTreeMap<String, String>>,
    data: V,
    form: V,
    params: form::Form,
    result: V,
    previous: Page,
    confirmed: bool,
    activity: bool,
    unread: bool,
    chats: V,
    filter: Entity<InputState>,
    filtering: bool,
    choosing: bool,
    closed_sections: [bool; 5],
    expanded: String,
    rule_filter: usize,
    form_catalog: V,
}

impl Cairn {
    fn new(api: Api, w: &mut Window, cx: &mut Cx) -> Self {
        let email = input(w, cx, "you@example.com");
        let code = input(w, cx, "8-digit email code");
        let search = input(w, cx, "Filter by name, project or status");
        for field in [&email, &code] {
            cx.subscribe_in(field, w, |this, _, event: &InputEvent, w, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.authenticate(w, cx)
                }
            })
            .detach();
        }
        let filter = input(w, cx, "Filter the Fil");
        cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();

        let editor = cx.new(|cx| TextareaState::new(w, cx).rows(12));
        cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.confirmed = false;
                cx.notify()
            }
        })
        .detach();
        let this = Self {
            api,
            alerts: Default::default(),
            live: None,
            stream_version: 0,
            options: V::Null,
            preview: None,
            diagram: None,
            session: V::Null,
            ceremony: None,
            challenge: String::new(),
            page: Page::Login,
            busy: false,
            refreshing: false,
            request_id: 0,
            appearance: None,
            generation: 0,
            error: String::new(),
            status: String::new(),
            email,
            code,
            search,
            editor,
            draft: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(3)
                    .placeholder("Message your agent…")
            }),
            pending: None,
            drafts: Default::default(),
            scroll: Default::default(),
            follow: true,
            files: vec![],
            agent: String::new(),
            project: String::new(),
            plan: false,
            selection: Default::default(),
            picker: Default::default(),
            plan_enabled: false,
            suggestions: None,
            data: V::Null,
            form: V::Null,
            params: Default::default(),
            result: V::Null,
            previous: Page::Fil,
            confirmed: false,
            activity: false,
            unread: false,
            chats: V::Null,
            filter,
            filtering: false,
            choosing: false,
            closed_sections: [false; 5],
            expanded: String::new(),
            rule_filter: 0,
            form_catalog: V::Null,
        };
        Theme::sync_system_appearance(Some(w), cx);

        this
    }

    fn poll(w: &mut Window, cx: &mut Cx) {
        cx.observe_keystrokes(|s, event, w, cx| {
            let key = &event.keystroke;
            if (key.modifiers.control || key.modifiers.platform) && key.key == "q" {
                cx.quit();
                return;
            }
            if s.picker.open() {
                if key.key == "escape" {
                    s.close_models(w, cx);
                }
                return;
            }
            if s.ceremony.is_some()
                || s.api.installation.is_empty()
                || !(key.modifiers.control || key.modifiers.platform)
            {
                return;
            }
            match key.key.as_str() {
                "k" => {
                    s.search_fil(w, cx);
                }
                "n" => s.page(Page::New, w, cx),
                "r" => s.refresh(w, cx, false),
                "enter"
                    if matches!(s.page, Page::Chat(_) | Page::New)
                        && s.draft.read(cx).focus_handle(cx).is_focused(w) =>
                {
                    s.send(
                        if key.modifiers.shift {
                            "queue"
                        } else {
                            "steer"
                        },
                        w,
                        cx,
                    );
                }
                _ => return,
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_appearance(w, |s, w, c| {
            if s.appearance.is_none() {
                Theme::sync_system_appearance(Some(w), c)
            }
        })
        .detach();
    }

    // The generation invalidates replies from an installation or view left in flight.
    fn request<T: Send + 'static>(
        &mut self,
        w: &Window,
        cx: &mut Cx,
        work: impl FnOnce(Api) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Cx) + 'static,
    ) {
        if self.busy {
            self.error = "An action is already in progress.".into();
            return;
        }
        self.busy = true;
        self.request_id += 1;
        let request_id = self.request_id;
        self.refreshing = false;
        self.error.clear();
        let generation = self.generation;
        let api = self.api.clone();
        let task = cx.background_executor().spawn(async move { work(api) });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |this, w, cx| {
                if generation != this.generation || request_id != this.request_id {
                    return;
                }
                this.busy = false;
                this.refreshing = false;
                match result {
                    Ok(value) => done(this, value, w, cx),
                    Err(message) => {
                        this.ceremony = None;
                        if message.starts_with("401 ") && this.page != Page::Login {
                            this.reset(w, cx)
                        }
                        this.status.clear();
                        this.error = message;
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify();
    }

    fn load_options(&mut self, w: &Window, cx: &mut Cx) {
        self.request(
            w,
            cx,
            |api| api.get("/account/options"),
            |this, v, _, _| this.options = v,
        );
    }

    fn clear_draft(&mut self, w: &mut Window, cx: &mut Cx) {
        self.draft.update(cx, |v, cx| v.set_value("", w, cx));
        self.pending = None;
        self.files.clear();
        self.plan = false;
    }

    fn open_created(&mut self, key: String, reply: V, send: bool, w: &mut Window, cx: &mut Cx) {
        // Keep the existing editor and files attached to the new chat even if delivery fails.
        self.agent.clear();
        self.project.clear();
        self.page = Page::Chat(key);
        self.follow = true;
        self.subscribe(w, cx);
        self.generation += 1;
        self.data = json!({"chat":reply});
        self.picker = Default::default();
        self.suggestions = None;
        self.choosing = false;
        self.scroll = Default::default();
        if send {
            self.send("queue", w, cx)
        } else {
            self.refresh(w, cx, false)
        }
    }

    fn page(&mut self, page: Page, w: &mut Window, cx: &mut Cx) {
        if let Some(key) = self.page.draft_key() {
            self.drafts.insert(
                key,
                chat::Draft {
                    message: self.draft.clone(),
                    files: std::mem::take(&mut self.files),
                    plan: self.plan,
                    selection: self.selection.clone(),
                    pending: self.pending.take(),
                },
            );
        }
        if let Some(chat) = page.draft_key() {
            let draft = self
                .drafts
                .remove(&chat)
                .unwrap_or_else(|| chat::Draft::new(w, cx));
            self.draft = draft.message;
            self.files = draft.files;
            self.plan = draft.plan;
            self.selection = draft.selection;
            self.pending = draft.pending;
            self.scroll = Default::default();
            self.follow = true;
        }
        self.generation += 1;
        self.busy = false;
        self.refreshing = false;
        self.error.clear();
        self.status.clear();
        self.search.update(cx, |v, cx| v.set_value("", w, cx));
        self.picker = Default::default();
        self.suggestions = None;
        self.choosing = false;
        self.expanded.clear();
        self.activity = false;
        self.preview = None;
        self.diagram = None;
        self.result = V::Null;
        self.confirmed = false;
        if page != Page::Form {
            self.editor.update(cx, |v, cx| v.set_value("", w, cx));
            self.form = V::Null;
            self.params = Default::default();
            self.data = V::Null;
        }
        self.page = page;
        self.refresh(w, cx, false);
        self.subscribe(w, cx);
    }

    fn refresh(&mut self, w: &mut Window, cx: &mut Cx, silent: bool) {
        let page = self.page.clone();
        if matches!(page, Page::Login | Page::Form) {
            return;
        }
        let fetch = move |api: Api| match page {
            Page::Fil => api.get("/chats"),
            Page::Account => api.get("/account/session"),
            Page::New => {
                let agents = api.get("/agents")?;
                let projects = api.get("/projects")?;
                let usable = api.get("/usable-agents")?;
                Ok(json!({
                    "agents": agents["agents"],
                    "projects": projects["projects"],
                    "usable": usable["agentIds"],
                }))
            }
            Page::Chat(chat) => api.opening(&chat),
            Page::Section("Nodes") => api.get("/nodes"),
            Page::Section("Conversations") => Ok(V::Null),
            Page::Section(name) => api.run(catalog::route(workspace::index(name)), &json!({})),
            _ => unreachable!(),
        };
        self.request(w, cx, fetch, move |this, data, w, cx| {
            if matches!(this.page, Page::Chat(_) | Page::Fil)
                && this.live.as_ref().is_some_and(|stream| stream.connected)
            {
                return;
            }
            if this.page == Page::Fil {
                this.chats = data;
                return;
            }
            if this.page == Page::Account {
                if data["authenticated"] != true {
                    this.reset(w, cx);
                    return;
                }
                this.api.csrf = text(&data["csrf"]).to_owned();
                this.session = data;
                if !rows(&this.session["installations"])
                    .iter()
                    .any(|i| i["id"] == this.api.installation)
                {
                    this.live = None;
                    this.stream_version += 1;
                    this.api.installation.clear();
                    this.drafts.clear();
                    this.chats = V::Null;
                }
                return;
            }
            if this.page == Page::New && !silent {
                if !rows(&data["projects"])
                    .iter()
                    .any(|p| p["id"] == this.project)
                {
                    this.project.clear()
                }
                if !rows(&data["usable"]).contains(&json!(this.agent)) {
                    this.agent = rows(&data["usable"])
                        .first()
                        .map(text)
                        .unwrap_or_default()
                        .into();
                    this.project.clear();
                }
            }
            if matches!(this.page, Page::Chat(_))
                && this.follow
                && this.data["entries"] != data["entries"]
            {
                this.scroll.scroll_to_bottom()
            }
            if let Some(chat) = data.get("chat")
                && chat["id"].is_string()
            {
                let mut summary = chat.clone();
                for key in ["messages", "questions", "execution", "sideQuestions"] {
                    summary.as_object_mut().unwrap().remove(key);
                }
                if let Some(chats) = this.chats.as_array_mut() {
                    if let Some(existing) = chats.iter_mut().find(|item| item["id"] == chat["id"]) {
                        *existing = summary
                    } else {
                        chats.insert(0, summary)
                    }
                }
            }
            this.data = data;
        });
        // User commands supersede an automatic read without waiting on the network.
        if silent {
            self.busy = false;
            self.refreshing = true;
        }
    }

    fn cycle_theme(&mut self, w: &mut Window, cx: &mut Cx) {
        self.appearance = match self.appearance {
            None => Some(ThemeMode::Dark),
            Some(ThemeMode::Dark) => Some(ThemeMode::Light),
            Some(ThemeMode::Light) => None,
        };
        if let Some(mode) = self.appearance {
            Theme::change(mode, Some(w), cx)
        } else {
            Theme::sync_system_appearance(Some(w), cx)
        }
    }

    fn reset(&mut self, w: &mut Window, cx: &mut Cx) {
        let generation = self.generation + 1;
        let version = self.stream_version + 1;
        *self = Self::new(Api::new(self.api.origin.clone()), w, cx);
        self.generation = generation;
        self.stream_version = version;
        self.busy = false;
        self.load_options(w, cx);
    }

    fn accept(&mut self, session: V, w: &mut Window, cx: &mut Cx) {
        if session["authenticated"] != true || text(&session["csrf"]).is_empty() {
            self.error = "The sign-in was not completed.".into();
            return;
        }
        self.api.csrf = text(&session["csrf"]).into();
        self.challenge.clear();
        self.code.update(cx, |v, cx| v.set_value("", w, cx));
        self.session = session;
        if let [installation] = rows(&self.session["installations"])
            && installation["online"] == true
        {
            self.api.installation = text(&installation["id"]).into();
            self.page(Page::Fil, w, cx)
        } else {
            self.page(Page::Account, w, cx)
        }
    }

    fn authenticate(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.page != Page::Login || self.busy {
            return;
        }
        let email = self.email.read(cx).value().trim().to_owned();
        let code = self.code.read(cx).value().trim().to_owned();
        let challenge = self.challenge.clone();
        if challenge.is_empty() {
            if !email.contains('@') {
                self.error = "Enter your email address.".into();
                return;
            }
            self.request(
                w,
                cx,
                move |api| api.post("/account/email-code", json!({"email":email})),
                |this, data, w, cx| {
                    this.challenge = text(&data["challenge"]).into();
                    this.code.update(cx, |v, cx| v.focus(w, cx));
                },
            )
        } else {
            if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_digit()) {
                self.error = "Enter the eight digits from the email.".into();
                return;
            }
            self.request(
                w,
                cx,
                move |api| {
                    api.post(
                        "/account/verify",
                        json!({"challenge":challenge,"code":code}),
                    )
                },
                Self::accept,
            )
        }
    }

    fn oauth(&mut self, provider: &'static str, w: &mut Window, cx: &mut Cx) {
        if self.busy {
            return;
        }
        self.status = "Confirm in your browser, then return to Cairn.".into();
        self.request(
            w,
            cx,
            move |api| {
                let root = format!("/account/oauth/{provider}");
                let handover = api.post(&format!("{root}/start"), json!({"desktop":true}))?;
                let url =
                    url::Url::parse(text(&handover["url"])).map_err(|_| "Invalid sign-in link")?;
                if url.origin() != api.origin.origin()
                    || url.path() != format!("/api{root}/native/browser")
                    || url.password().is_some()
                    || !url.username().is_empty()
                {
                    return Err("Update Beacon to enable desktop sign-in.".into());
                }
                open::that_detached(url.as_str()).map_err(|_| "Could not open browser")?;
                for _ in 0..150 {
                    std::thread::sleep(Duration::from_secs(2));
                    let reply = api.post(
                        &format!("{root}/native/finish"),
                        json!({"challenge":handover["challenge"],"secret":handover["secret"]}),
                    )?;
                    if reply["pending"] != true {
                        return Ok(reply);
                    }
                }
                Err("Sign-in expired. Try again.".into())
            },
            Self::accept,
        )
    }

    fn login(&self, cx: &mut Cx) -> Div {
        let verify = !self.challenge.is_empty();
        let mut panel = card(cx)
            .p_8()
            .w(px(440.))
            .gap_4()
            .child(
                div()
                    .text_color(color(cx, ACCENT, 0x9ac4fa))
                    .font_weight(gpui_kit::FontWeight::BOLD)
                    .child(row().child(logo()).child("CAIRN")),
            )
            .child(heading(if verify {
                "Check your email"
            } else {
                "Sign in to Cairn"
            }))
            .child(muted(
                cx,
                if verify {
                    format!("Enter the code sent to {}", self.email.read(cx).value())
                } else {
                    self.api.origin.origin().ascii_serialization()
                },
            ));
        if !verify {
            if self.options["passkeys"] == true {
                panel = panel.child(button(
                    cx,
                    "passkey",
                    "Sign in with a security key",
                    false,
                    |s, w, c| s.passkey("login", w, c),
                ))
            }
            panel = panel.child(button(
                cx,
                "restore",
                "Resume saved session",
                false,
                Self::restore,
            ));
            for (provider, label) in [
                ("github", "Continue with GitHub"),
                ("google", "Continue with Google"),
            ] {
                if self.options[provider] == true {
                    panel = panel.child(button(cx, provider, label, false, move |s, w, c| {
                        s.oauth(provider, w, c)
                    }))
                }
            }
        }
        panel = panel
            .child(Input::new(if verify { &self.code } else { &self.email }).disabled(self.busy))
            .child(button(
                cx,
                "login",
                if self.busy {
                    "Please wait…"
                } else if verify {
                    "Sign in"
                } else {
                    "Send code"
                },
                true,
                Self::authenticate,
            ));
        if self.busy && !self.status.is_empty() {
            panel = panel.child(button(cx, "cancel", "Cancel", false, Self::reset));
        }
        if verify && !self.busy {
            panel = panel.child(button(cx, "change", "Change email", false, |s, w, c| {
                s.code.update(c, |field, c| field.set_value("", w, c));
                s.error.clear();
                s.challenge.clear()
            }))
        }
        div()
            .flex()
            .size_full()
            .justify_center()
            .items_center()
            .child(panel)
    }
}

impl Render for Cairn {
    fn render(&mut self, w: &mut Window, cx: &mut Cx) -> impl IntoElement {
        self.video_tick(w);
        let mut body = stack()
            .gap_0()
            .size_full()
            .font_family("DM Sans 9pt")
            .bg(color(cx, CANVAS, 0x0f0f14))
            .text_color(color(cx, INK, 0xf3f2f7))
            .text_size(px(13.));
        if !self.error.is_empty() {
            body = body.child(
                row()
                    .bg(rgb(0xffe6dc))
                    .text_color(rgb(INK))
                    .p_2()
                    .child(self.error.clone())
                    .child(button(cx, "dismiss", "Dismiss", false, |s, _, _| {
                        s.error.clear()
                    })),
            );
        }
        if !self.status.is_empty() {
            body = body.child(
                row()
                    .bg(rgb(0xe4f6ed))
                    .text_color(rgb(INK))
                    .p_2()
                    .child(self.status.clone())
                    .child(button(cx, "ok", "OK", false, |s, _, _| s.status.clear())),
            );
        }
        if let Some(ceremony) = &self.ceremony {
            return body.child(self.prompt_key(ceremony, cx));
        }
        if self.page == Page::Login {
            return body.child(self.login(cx));
        }
        if matches!(self.page, Page::New | Page::Chat(_)) && !self.data.is_null() {
            self.prepare_models(cx);
        }
        let main = match self.page.clone() {
            Page::Account => self.account(cx),
            Page::Fil => self.fil(cx),
            Page::Chat(chat) => self.chat(&chat, cx),
            Page::New => self.new_chat(cx),
            Page::Section(name) => self.section(name, cx),
            Page::Form => self.form(cx),
            Page::Login => unreachable!(),
        };
        body.child(div().flex().flex_1().min_h_0().child(self.nav(cx)).child(
            main.flex_1().min_w_0().when(
                !matches!(
                    self.page,
                    Page::Chat(_) | Page::New | Page::Fil | Page::Section("Rules")
                ),
                |body| body.p_8(),
            ),
        ))
        .when(self.picker.open(), |body| {
            body.relative().child(self.model_menu(w, cx))
        })
    }
}

fn main() {
    let value =
        std::env::var("CAIRN_BEACON_ORIGIN").unwrap_or_else(|_| origin::DEFAULT_BEACON.into());
    let Some(origin) = origin::beacon(&value) else {
        eprintln!("Expected an HTTPS Beacon origin or a loopback server");
        std::process::exit(2)
    };
    let api = Api::new(origin);
    let app = gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(gpui_kit::QuitMode::Explicit);
    app.on_reopen(device::reopen);
    app.run(move |cx: &mut App| {
        cx.set_app_identity("build.cairn.desktop", "Cairn");
        shell::fonts(cx);
        gpui_kit::init(cx);
        device::install(cx);
        open_window(cx, api, false);
    })
}

fn open_window(cx: &mut App, api: Api, resume: bool) {
    let bounds = Bounds::centered(None, size(px(1220.), px(800.)), cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Cairn".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        app_id: Some("build.cairn.desktop".into()),
        window_min_size: Some(size(px(820.), px(560.))),
        ..Default::default()
    };
    let open = gpui_kit::open_window(options, cx, move |w, cx| {
        cx.new(|cx| {
            Cairn::poll(w, cx);
            let mut view = Cairn::new(api, w, cx);
            device::on_close(w, cx);
            if resume {
                view.request(
                    w,
                    cx,
                    |api| Ok((api.get("/account/session")?, api.get("/account/options")?)),
                    |s, (session, options), w, c| {
                        if session["authenticated"] == true {
                            s.alerts.enabled = true;
                            s.options = options;
                            s.accept(session, w, c);
                        } else {
                            s.reset(w, c)
                        }
                    },
                )
            } else {
                view.load_options(w, cx)
            }
            view
        })
    });
    cx.spawn(async move |cx| {
        open.await.expect("Could not open Cairn");
        cx.update(|cx| cx.activate(true))
    })
    .detach();
}
