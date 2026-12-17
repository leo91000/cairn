use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct Alerts {
    pub enabled: bool,

    installation: String,
    unread: BTreeMap<String, u64>,
}

impl Alerts {
    fn changes(&mut self, installation: &str, chats: &V) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let current: BTreeMap<_, _> = rows(chats)
            .iter()
            .filter(|chat| {
                chat["unread"] == true && chat["snoozedUntil"].as_u64().unwrap_or_default() <= now
            })
            .map(|chat| {
                (
                    text(&chat["id"]).to_owned(),
                    chat["readAt"]
                        .as_u64()
                        .or(chat["finishedAt"].as_u64())
                        .unwrap_or_default(),
                )
            })
            .collect();
        let changed = self.installation == installation
            && current
                .iter()
                .any(|(id, stamp)| self.unread.get(id) != Some(stamp));
        self.installation = installation.into();
        self.unread = current;
        changed
    }
}

impl Cairn {
    pub fn notify_changes(&mut self, cx: &mut Cx) {
        if self.alerts.changes(&self.api.installation, &self.chats) {
            cx.show_system_notification(gpui_kit::SystemNotification {
                tag: "cairn-unread".into(),
                title: "Cairn".into(),
                body: "New activity in your Fil".into(),
                actions: vec![],
            });
        }
    }

    pub fn remember(&mut self, _: &mut Window, cx: &mut Cx) {
        let Some(token) = self.api.session_cookie() else {
            self.error = "Sign in again before saving this session.".into();
            return;
        };
        let save = cx.write_credentials(&self.api.keychain_id(), "Cairn", &token);
        let generation = self.generation;
        cx.spawn(async move |view, cx| {
            let saved = save.await.is_ok();
            let _ = view.update(cx, |s, c| {
                if generation != s.generation {
                    return;
                }
                if saved {
                    s.status = "Session saved in the system keychain.".into()
                } else {
                    s.error = "Could not save this session in the system keychain.".into()
                }
                c.notify()
            });
        })
        .detach();
    }

    pub fn restore(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.busy {
            return;
        }
        self.busy = true;
        let load = cx.read_credentials(&self.api.keychain_id());
        cx.spawn_in(w, async move |view, cx| {
            let item = load.await;
            let _ = view.update_in(cx, |s, w, c| {
                s.busy = false;
                if let Ok(Some((_, saved))) = item
                    && s.api.restore_cookie(&saved)
                {
                    s.request(w, c, |api| api.get("/account/session"), Self::accept)
                } else {
                    s.error = "No saved session found for this Beacon.".into();
                    c.notify()
                }
            });
        })
        .detach()
    }

    pub fn forget(&mut self, cx: &mut Cx) {
        cx.delete_credentials(&self.api.keychain_id()).detach();
        cx.dismiss_system_notification("cairn-unread").detach();
    }
}

// An opted-in close retains the authenticated transport, never a hidden editor.
// The OS notification offers both a route back and an explicit way to quit.
pub struct Listener {
    api: Api,
    task: tokio::task::JoinHandle<()>,
    _delivery: gpui_kit::Task<()>,
}

impl gpui_kit::Global for Listener {}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn background_notice(cx: &App, body: &'static str) {
    cx.show_system_notification(gpui_kit::SystemNotification {
        tag: "cairn-background".into(),
        title: "Cairn".into(),
        body: body.into(),
        actions: vec![
            gpui_kit::SystemNotificationAction {
                id: "open".into(),
                label: "Open Cairn".into(),
            },
            gpui_kit::SystemNotificationAction {
                id: "quit".into(),
                label: "Quit".into(),
            },
        ],
    });
}

pub fn reopen(cx: &mut App) {
    if cx.has_global::<Listener>() {
        let listener = cx.remove_global::<Listener>();
        cx.dismiss_system_notification("cairn-background").detach();
        open_window(cx, listener.api.clone(), true);
    } else {
        cx.activate(true)
    }
}

pub fn install(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() && !cx.has_global::<Listener>() {
            cx.quit()
        }
    })
    .detach();
    cx.on_system_notification_response(|event, cx| {
        if event.action_id.as_deref() == Some("quit") && cx.has_global::<Listener>() {
            cx.remove_global::<Listener>();
            cx.quit()
        } else {
            reopen(cx)
        }
    });
}

pub fn on_close(w: &mut Window, cx: &mut Cx) {
    let view = cx.weak_entity();
    w.on_window_should_close(cx, move |_, cx| {
        let Some(view) = view.upgrade() else {
            return true;
        };
        let s = view.read(cx);
        if !s.alerts.enabled || s.api.installation.is_empty() || s.session["authenticated"] != true
        {
            return true;
        }
        let mut alerts = s.alerts.clone();
        let mut chats = s.chats.clone();
        let api = s.api.clone();
        let installation = api.installation.clone();
        let (tx, rx) = async_channel::bounded(4);
        let subscription = api.clone();
        let task = live::RUNTIME.spawn(async move {
            let path = "/api/chats/stream?after=0&listPages=1";
            while !tx.is_closed() {
                if live::relay(&subscription, path, &tx).await.is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        let delivery = cx.spawn(async move |c| {
            while let Ok(event) = rx.recv().await {
                match event {
                    live::Event::Expired | live::Event::Unavailable | live::Event::Upgrade => {
                        c.update(|cx| cx.quit());
                        break;
                    }
                    live::Event::Batch { mut batch, .. } => {
                        live::update_list(&mut chats, &mut batch);
                        if alerts.changes(&installation, &chats) {
                            c.update(|cx| background_notice(cx, "New activity in your Fil"));
                        }
                    }
                    _ => {}
                }
            }
        });
        cx.set_global(Listener {
            api,
            task,
            _delivery: delivery,
        });
        background_notice(cx, "Listening for activity in the background");
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_suppress_the_initial_list_duplicate_events_and_other_installations() {
        let mut alerts = Alerts::default();
        let first = json!([{"id":"a","unread":true,"readAt":1}]);
        let second = json!([{"id":"a","unread":true,"readAt":2}]);
        assert!(!alerts.changes("one", &first));
        assert!(!alerts.changes("one", &first));
        assert!(alerts.changes("one", &second));
        assert!(!alerts.changes("two", &first));
        assert!(!alerts.changes("two", &json!([])));
    }
}
