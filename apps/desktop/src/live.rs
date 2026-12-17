//! A subscription owns its decoder. Reconnects start with a fresh atomic
//! window, so a partially received card or list never becomes a resume point.
use super::*;
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::time::timeout;

pub static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()
        .unwrap()
});

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub type StreamResult<T = ()> = std::result::Result<T, Error>;

pub type Sender = async_channel::Sender<Event>;

pub enum Event {
    Batch { batch: V, first: bool, direct: bool },
    Reconnecting,
    Expired,
    Unavailable,
    Upgrade,
}

#[derive(Default)]
pub struct Frames {
    buffer: Vec<u8>,
    split: Option<(String, String, usize)>,
    pages: Vec<V>,
    started: bool,
}

impl Frames {
    fn frame(&mut self, frame: &str) -> StreamResult<Option<V>> {
        let mut kind = "";
        let mut data = String::new();
        let mut cursor = None;
        for line in frame.lines() {
            if let Some(value) = line.strip_prefix("event:") {
                kind = value.trim()
            }
            if let Some(value) = line.strip_prefix("data:") {
                data.push_str(value.trim_start())
            }
            if let Some(value) = line.strip_prefix("id:") {
                cursor = Some(value.trim().parse::<u64>()?)
            }
        }
        if !matches!(kind, "batch" | "list-page") {
            return Ok(None);
        }
        let mut value: V = serde_json::from_str(&data)?;
        if let Some(index) = value.get("index") {
            let (expected, parts, n) = self
                .split
                .get_or_insert_with(|| (kind.into(), String::new(), 0));
            let part = text(&value["data"]);
            if index != *n
                || kind != expected
                || part.is_empty()
                || parts.len() + part.len() > 64 * 1024 * 1024
            {
                return Err("Invalid stream fragment".into());
            }
            *n += 1;
            parts.push_str(part);
            if value["last"] == false {
                return Ok(None);
            }
            if value["last"] != true {
                return Err("Missing fragment boundary".into());
            }
            value = serde_json::from_str(parts)?;
            self.split = None;
            if kind == "list-page" {
                value = V::Array(vec![value])
            }
        } else if self.split.is_some() {
            return Err("Incomplete fragment".into());
        }
        if kind == "list-page" {
            if !(1..=256).contains(&rows(&value).len()) {
                return Err("Invalid list page".into());
            }
            self.pages.append(value.as_array_mut().unwrap());
            return Ok(None);
        }
        if cursor.is_none()
            || !value["events"].is_array()
            || !value["reset"].is_boolean()
            || !value["more"].is_boolean()
        {
            return Err("Invalid stream batch".into());
        }
        if !self.pages.is_empty() || value["state"].get("listCount").is_some() {
            if value["state"]["listCount"] != self.pages.len() || !value["state"]["chats"].is_null()
            {
                return Err("Incomplete list".into());
            }
            value["state"]["chats"] = V::Array(std::mem::take(&mut self.pages));
        }
        Ok(Some(value))
    }

    pub async fn receive(&mut self, chunk: &[u8], tx: &Sender, direct: bool) -> StreamResult {
        for block in chunk.split_inclusive(|b| *b == b'\n') {
            self.buffer.extend_from_slice(block);
            if self.buffer.len() > 10 * 1024 * 1024 {
                return Err("Stream frame too large".into());
            }
            if self.buffer.ends_with(b"\n\n") || self.buffer.ends_with(b"\r\n\r\n") {
                let raw = std::mem::take(&mut self.buffer);
                if let Some(batch) = self.frame(std::str::from_utf8(&raw)?)? {
                    tx.send(Event::Batch {
                        batch,
                        first: !self.started,
                        direct,
                    })
                    .await?;
                    self.started = true;
                }
            }
        }
        Ok(())
    }
}

pub fn update_list(chats: &mut V, batch: &mut V) {
    if batch["state"]["chats"].is_array() {
        *chats = batch["state"]["chats"].take()
    }
    let delta = &batch["chatChanges"];
    if delta.is_null() {
        return;
    }
    let Some(list) = chats.as_array_mut() else {
        return;
    };
    let removed = rows(&delta["removed"])
        .iter()
        .map(text)
        .collect::<std::collections::HashSet<_>>();
    list.retain(|v| !removed.contains(text(&v["id"])));
    let mut new_rows = Vec::new();
    let mut by_id: HashMap<_, _> = list
        .iter_mut()
        .map(|v| (text(&v["id"]).to_owned(), v))
        .collect();
    for update in rows(&delta["upserts"]) {
        if let Some(item) = by_id.get_mut(text(&update["id"])) {
            **item = update.clone()
        } else {
            new_rows.push(update.clone())
        }
    }
    new_rows.append(list);
    *list = new_rows;
    if let Some(order) = delta["order"].as_array() {
        let mut known: HashMap<_, _> = list
            .drain(..)
            .map(|v| (text(&v["id"]).to_owned(), v))
            .collect();
        list.extend(order.iter().filter_map(|id| known.remove(text(id))));
    }
}

pub fn apply(data: &mut V, mut batch: V, first: bool) {
    if first || batch["reset"] == true {
        *data = json!({})
    }
    if let Some(state) = batch["state"].as_object_mut() {
        for (key, value) in state {
            if key != "chats" {
                data[key] = value.take()
            }
        }
    }
    if !batch["history"].is_null() {
        data["history"] = batch["history"].take()
    }
    if let Some(oldest) = batch["oldest"].as_u64()
        && data["oldest"]
            .as_u64()
            .is_none_or(|current| current == 0 || oldest <= current)
    {
        data["oldest"] = oldest.into();
        data["hasOlder"] = V::Bool(batch["hasOlder"] == true);
    }
    if !data["entries"].is_array() {
        data["entries"] = json!([])
    }
    if !data["events"].is_array() {
        data["events"] = json!([])
    }
    for event in rows(&batch["events"]) {
        let events = data["events"].as_array_mut().unwrap();
        if let Some(previous) = events.last_mut().filter(|v| v["id"] == event["id"]) {
            *previous = event.clone()
        } else {
            events.push(event.clone())
        }
    }
    let entries = data["entries"].as_array_mut().unwrap();
    for change in rows(&batch["entries"]) {
        if change["kind"] == "upsert" {
            let entry = &change["entry"];
            if let Some(v) = entries.iter_mut().find(|v| v["id"] == entry["id"]) {
                *v = entry.clone()
            } else {
                entries.push(entry.clone())
            }
        } else if let Some(entry) = entries.iter_mut().find(|v| v["id"] == change["id"]) {
            if let V::String(body) = &mut entry["content"]["text"] {
                body.push_str(text(&change["text"]))
            }
            for field in ["revision", "source", "updatedAt"] {
                entry[field] = change[field].clone()
            }
        }
    }
    entries.sort_by_key(|e| e["position"].as_u64());
}

pub async fn relay(api: &Api, path: &str, tx: &Sender) -> StreamResult {
    let response = api
        .http
        .get(format!(
            "{}api/installations/{}{}",
            api.origin, api.installation, path
        ))
        .header("Origin", api.origin.origin().ascii_serialization())
        .header("Accept", "text/event-stream")
        .send()
        .await?;
    let terminal = match response.status().as_u16() {
        401 => Some(Event::Expired),
        403 | 404 | 410 => Some(Event::Unavailable),
        426 => Some(Event::Upgrade),
        _ => None,
    };
    if let Some(event) = terminal {
        tx.send(event).await?;
        return Ok(());
    }
    let mut response = response.error_for_status()?;
    let mut frames = Frames::default();
    while let Some(bytes) = timeout(Duration::from_secs(40), response.chunk()).await?? {
        frames.receive(&bytes, tx, false).await?
    }
    Err("Stream ended".into())
}

pub struct Subscription {
    pub task: tokio::task::JoinHandle<()>,
    pub direct: bool,
    pub connected: bool,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.task.abort()
    }
}

impl Cairn {
    pub fn subscribe(&mut self, w: &Window, cx: &mut Cx) {
        self.live = None;
        self.stream_version += 1;
        let version = self.stream_version;
        if self.api.installation.is_empty() {
            return;
        }
        let chat = match &self.page {
            Page::Chat(id) if self.follow => Some(id.clone()),
            Page::Chat(_) | Page::Fil | Page::New | Page::Section("Rules") | Page::Form => None,
            _ if self.alerts.enabled => None,
            _ => return,
        };
        let path = chat.as_ref().map_or_else(
            || "/api/chats/stream?after=0&listPages=1".to_string(),
            |id| format!("/api/chats/{id}/stream?after=0&window=1&list=1&listPages=1"),
        );
        let api = self.api.clone();
        let (tx, rx) = async_channel::bounded(8);
        let task = RUNTIME.spawn(async move {
            let mut delay = 1;
            if direct::stream(&api, &path, &tx).await.is_ok() {
                return;
            }
            while !tx.is_closed() {
                if relay(&api, &path, &tx).await.is_ok() {
                    return;
                }
                if tx.send(Event::Reconnecting).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(delay)).await;
                delay = (delay * 2).min(15);
            }
        });
        self.live = Some(Subscription {
            task,
            direct: false,
            connected: false,
        });
        let api = self.api.clone();
        cx.spawn_in(w, async move |view, c| {
            while let Ok(mut event) = rx.recv().await {
                if let Event::Batch { batch, .. } = &mut event
                    && (!rows(&batch["largeEntries"]).is_empty()
                        || rows(&batch["events"])
                            .iter()
                            .any(|e| e["payload"]["_cairnEventContent"] == true))
                    && let Some(chat) = &chat
                {
                    let api = api.clone();
                    let path = format!("/chats/{chat}");
                    let mut full = batch.take();
                    let Ok(expanded) = c
                        .background_executor()
                        .spawn(async move {
                            api.expand(&path, &mut full)?;
                            Ok::<_, String>(full)
                        })
                        .await
                    else {
                        let _ = view.update_in(c, |s, w, c| {
                            if s.stream_version == version {
                                s.subscribe(w, c)
                            }
                        });
                        break;
                    };
                    *batch = expanded;
                }
                let active = view.update_in(c, |s, w, c| {
                    if s.stream_version != version {
                        return false;
                    }
                    match event {
                        Event::Batch {
                            mut batch,
                            first,
                            direct,
                        } => {
                            if let Some(live) = &mut s.live {
                                live.direct = direct;
                                live.connected = true
                            }
                            if let Some(enabled) = batch["state"]["planTurnsEnabled"].as_bool() {
                                s.plan_enabled = enabled;
                            }
                            update_list(&mut s.chats, &mut batch);
                            if s.alerts.enabled && s.chats.is_array() {
                                s.notify_changes(c)
                            }
                            if chat.is_some() && s.follow {
                                let scroll = first || !rows(&batch["entries"]).is_empty();
                                apply(&mut s.data, batch, first);
                                if let Some((key, _)) = &s.preview
                                    && !rows(&s.data["artifacts"])
                                        .iter()
                                        .any(|file| file["id"] == key.as_str())
                                {
                                    s.preview = None;
                                }
                                if scroll && !s.activity && s.result.is_null() {
                                    s.scroll.scroll_to_bottom()
                                }
                            }
                        }
                        Event::Expired => s.reset(w, c),
                        Event::Unavailable => {
                            if let Some(id) = &chat {
                                s.page(Page::Fil, w, c);
                                s.drafts.remove(id);
                            } else {
                                s.api.installation.clear();
                                s.drafts.clear();
                                s.chats = V::Null;
                                s.page(Page::Account, w, c);
                            }
                            s.error =
                                "This workspace or conversation is no longer available.".into();
                        }
                        Event::Upgrade => {
                            s.error = "Update Cairn to continue.".into();
                            s.live = None;
                        }
                        Event::Reconnecting => {
                            if let Some(live) = &mut s.live {
                                live.connected = false
                            }
                        }
                    }
                    c.notify();
                    true
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        })
        .detach()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_earliest_boundary_and_replaces_removed_chats() {
        let mut data = V::Null;
        apply(&mut data, json!({"oldest":7,"hasOlder":true}), true);
        apply(&mut data, json!({"oldest":20,"hasOlder":false}), false);
        assert_eq!(data["oldest"], 7);
        assert_eq!(data["hasOlder"], true);
        apply(&mut data, json!({"reset":true,"oldest":10}), false);
        assert_eq!(data["hasOlder"], false);
        let mut list = json!([{"id":"a"},{"id":"b"}]);
        update_list(
            &mut list,
            &mut json!({"chatChanges":{"upserts":[{"id":"c"}],"removed":["a"]}}),
        );
        assert_eq!(list, json!([{"id":"c"},{"id":"b"}]));
    }

    #[test]
    fn rejects_incomplete_fragments_and_incomplete_list_snapshots() {
        let mut decoder = Frames::default();
        assert!(
            decoder
                .frame("event: batch\ndata: {\"index\":1,\"last\":true,\"data\":\"x\"}")
                .is_err()
        );
        assert!(decoder.frame("event: batch\nid: 4\ndata: {\"events\":[],\"reset\":false,\"more\":false,\"state\":{\"listCount\":1}}").is_err());
    }

    #[test]
    fn handles_split_utf8_snapshots_and_deltas() {
        let (tx, rx) = async_channel::bounded(2);
        let mut decoder = Frames::default();
        let frame = "event: list-page\ndata: [{\"id\":\"a\",\"title\":\"été\"}]\n\nevent: batch\nid: 4\ndata: {\"events\":[],\"reset\":false,\"more\":false,\"state\":{\"listCount\":1}}\n\n";
        for byte in frame.as_bytes() {
            RUNTIME
                .block_on(decoder.receive(&[*byte], &tx, false))
                .unwrap()
        }
        let Event::Batch { mut batch, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        let mut list = V::Null;
        update_list(&mut list, &mut batch);
        assert_eq!(list[0]["title"], "été");
        update_list(
            &mut list,
            &mut json!({"chatChanges":{"upserts":[{"id":"b"}],"order":["b","a"]}}),
        );
        assert_eq!(list[0]["id"], "b");
    }
}
