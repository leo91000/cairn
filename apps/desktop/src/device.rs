use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Alerts {
    pub enabled: bool,
    pending: bool,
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
    pub fn check_alerts(&mut self, cx: &mut Cx) {
        if self.alerts.pending
            || self.api.installation.is_empty()
            || (!self.alerts.enabled
                && !matches!(
                    self.page,
                    Page::New | Page::Chat(_) | Page::Section("Rules")
                ))
        {
            return;
        }
        self.alerts.pending = true;
        let api = self.api.clone();
        let installation = api.installation.clone();
        let task = cx
            .background_executor()
            .spawn(async move { api.get("/chats") });
        cx.spawn(async move |view, cx| {
            let reply = task.await;
            let _ = view.update(cx, |s, cx| {
                s.alerts.pending = false;
                if installation != s.api.installation {
                    return;
                }
                let Ok(chats) = reply else { return };
                let changed = s.alerts.enabled && s.alerts.changes(&installation, &chats);
                s.chats = chats;
                cx.notify();
                if changed {
                    cx.show_system_notification(gpui_kit::SystemNotification {
                        tag: "cairn-unread".into(),
                        title: "Cairn".into(),
                        body: "New activity in your Fil".into(),
                        actions: vec![],
                    });
                }
            });
        })
        .detach();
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
