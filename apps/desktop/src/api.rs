use reqwest::{
    Method,
    blocking::{Client, RequestBuilder, Response},
    redirect::Policy,
};
use serde_json::{Value as V, json};
use std::{path::PathBuf, time::Duration};
use url::Url;
use uuid::Uuid;

pub type Result<T = V> = std::result::Result<T, String>;

pub fn text(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}

pub fn rows(v: &V) -> &[V] {
    v.as_array().map_or(&[], Vec::as_slice)
}

pub fn id() -> String {
    Uuid::new_v4().to_string()
}

#[derive(Clone)]
pub struct Api {
    pub origin: Url,
    client: Client,
    cookies: std::sync::Arc<reqwest::cookie::Jar>,
    pub csrf: String,
    pub installation: String,
}

fn send(request: RequestBuilder) -> Result<Response> {
    let reply = request
        .send()
        .map_err(|_| "Could not reach Beacon. Check your connection.")?;
    if !reply.status().is_success() {
        let status = reply.status();
        let body = reply.json::<V>().unwrap_or_default();
        return Err(format!("{} {}", status, text(&body["error"])));
    }
    Ok(reply)
}

fn decode(request: RequestBuilder) -> Result {
    let resp = send(request)?;
    if resp.status() == 204 {
        return Ok(V::Null);
    }
    resp.json()
        .map_err(|_| "Unexpected response from Beacon".into())
}

impl Api {
    pub fn new(origin: Url) -> Self {
        let cookies = std::sync::Arc::new(reqwest::cookie::Jar::default());
        let client = Client::builder()
            .cookie_provider(cookies.clone())
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(40))
            .build()
            .expect("Cannot initialize HTTP");
        Self {
            origin,
            client,
            cookies,
            csrf: String::new(),
            installation: String::new(),
        }
    }

    pub fn keychain_id(&self) -> String {
        format!(
            "cairn-desktop:{}",
            self.origin.origin().ascii_serialization()
        )
    }

    pub fn session_cookie(&self) -> Option<Vec<u8>> {
        use reqwest::cookie::CookieStore;
        self.cookies
            .cookies(&self.origin)?
            .to_str()
            .ok()?
            .split(';')
            .find_map(|part| part.trim().strip_prefix("cairn_session="))
            .map(|token| token.as_bytes().to_vec())
    }

    pub fn restore_cookie(&self, saved: &[u8]) -> bool {
        if saved.len() != 64 || !saved.iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        let secure = if self.origin.scheme() == "https" {
            "; Secure"
        } else {
            ""
        };
        let token = std::str::from_utf8(saved).expect("ASCII token");
        self.cookies.add_cookie_str(
            &format!("cairn_session={token}; HttpOnly; SameSite=Lax; Path=/{secure}"),
            &self.origin,
        );
        true
    }

    pub fn request(&self, method: &str, path: &str) -> Result<RequestBuilder> {
        let prefix = if path.starts_with("/account/")
            || path.starts_with("/installations")
            || path.starts_with("/mcp/oauth/")
        {
            "/api".into()
        } else {
            if Uuid::parse_str(&self.installation).is_err() {
                return Err("Select an installation first".into());
            }
            let api = if path.starts_with("/tokens") {
                ""
            } else {
                "/api"
            };
            format!("/api/installations/{}{api}", self.installation)
        };
        let url = self
            .origin
            .join(&format!("{prefix}{path}"))
            .map_err(|_| "Invalid path")?;
        if url.origin() != self.origin.origin() || !url.path().starts_with(&format!("{prefix}/")) {
            return Err("Invalid API destination".into());
        }
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| "Invalid method")?;
        Ok(self
            .client
            .request(method, url)
            .header("Origin", self.origin.origin().ascii_serialization())
            .header("X-CSRF-Token", &self.csrf))
    }

    pub fn call(&self, method: &str, path: &str, body: &V) -> Result {
        let mut req = self.request(method, path)?;
        if !body.is_null() {
            req = req.json(body)
        }
        decode(req)
    }

    pub fn get(&self, path: &str) -> Result {
        self.call("GET", path, &V::Null)
    }

    pub fn post(&self, path: &str, body: V) -> Result {
        self.call("POST", path, &body)
    }

    pub fn upload(&self, chat: &str, files: &[(String, PathBuf)]) -> Result<()> {
        let mut total = 0;
        for (key, file) in files {
            let name = file
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("Invalid filename")?;
            let size = file.metadata().map_err(|_| "Cannot read attachment")?.len();
            total += size;
            if size > 10 * 1024 * 1024 || total > 40 * 1024 * 1024 || files.len() > 8 {
                return Err("Select up to 8 files, 10 MB per file and 40 MB in total.".into());
            }

            let req = self
                .request("PUT", &format!("/chats/{chat}/attachments/{key}"))?
                .query(&[("name", name)])
                .header("Content-Type", "application/octet-stream")
                .body(std::fs::File::open(file).map_err(|_| "Cannot open attachment")?);
            decode(req)?;
        }
        Ok(())
    }

    pub fn preview(&self, path: &str) -> Result<crate::files::Preview> {
        use crate::files::Preview;
        use gpui_kit::{Image, ImageFormat};
        use std::io::Read;
        const MAX: u64 = 10 * 1024 * 1024;
        let reply = send(self.request("GET", path)?)?;
        let mime = reply
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let format = match mime.split(';').next().unwrap_or_default() {
            "image/png" => Some(ImageFormat::Png),
            "image/jpeg" => Some(ImageFormat::Jpeg),
            "image/webp" => Some(ImageFormat::Webp),
            "image/gif" => Some(ImageFormat::Gif),
            _ => None,
        };
        let mut bytes = Vec::new();
        reply
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Incomplete preview")?;
        if bytes.len() as u64 > MAX {
            return Err("Preview exceeds 10 MB. Save the file to open it.".into());
        }
        match format {
            Some(format) => Ok(Preview::Image(Image::from_bytes(format, bytes).into())),
            None => String::from_utf8(bytes)
                .map(Preview::Text)
                .map_err(|_| "Save the file to view it.".into()),
        }
    }

    pub fn download(&self, path: &str, destination: PathBuf) -> Result<()> {
        let mut response = send(self.request("GET", path)?.timeout(Duration::from_secs(600)))?;
        let mut file = std::fs::File::create_new(&destination)
            .map_err(|_| "Choose a new, writable filename.")?;
        if response.copy_to(&mut file).is_err() {
            drop(file);
            let _ = std::fs::remove_file(destination);
            return Err("Incomplete download".into());
        }
        Ok(())
    }

    pub fn opening(&self, chat: &str) -> Result {
        let path = format!("/chats/{chat}");
        let mut page = self.get(&format!("{path}/opening"))?;
        if let Some(batches) = page["batches"].as_array_mut() {
            for batch in batches {
                for reference in rows(&batch["largeEntries"]).to_vec() {
                    let entry = self.large_card(&path, &reference["snapshot"])?;
                    if let Some(entries) = batch["entries"].as_array_mut() {
                        entries.push(json!({"kind":"upsert","entry":entry}));
                    }
                }
            }
        }
        opening_snapshot(&page)
    }

    fn large_card(&self, path: &str, snapshot: &V) -> Result {
        let mut data = String::new();
        let mut digest = V::Null;
        let mut total = V::Null;
        loop {
            let part = self.post(
                &format!("{path}/timeline-content"),
                json!({"snapshot":snapshot,"offset":data.len(),"sha256":digest}),
            )?;
            if part["chatId"] != snapshot["chatId"]
                || part["entryId"] != snapshot["id"]
                || part["offset"] != data.len()
                || (!digest.is_null() && (digest != part["sha256"] || total != part["totalBytes"]))
            {
                return Err("Timeline changed during transfer".into());
            }
            digest = part["sha256"].clone();
            total = part["totalBytes"].clone();
            let chunk = text(&part["data"]);
            data.push_str(chunk);
            if part["nextOffset"].is_null() && total == data.len() {
                break;
            }
            if chunk.is_empty() || part["nextOffset"] != data.len() {
                return Err("Invalid timeline cursor".into());
            }
        }
        let entry: V = serde_json::from_str(&data).map_err(|_| "Invalid timeline card")?;
        for key in ["id", "chatId", "source", "position", "revision"] {
            if entry[key] != snapshot[key] {
                return Err("Timeline card changed".into());
            }
        }
        Ok(entry)
    }
}

fn opening_snapshot(page: &V) -> Result {
    let batches = rows(&page["batches"]);
    if !batches.last().is_some_and(|b| b["more"] == false) {
        return Err("Incomplete conversation".into());
    }
    let mut state = V::Null;
    let mut cards = std::collections::BTreeMap::new();
    let mut events = vec![];
    for batch in batches {
        if batch["reset"] == true {
            cards.clear();
            events.clear()
        }
        if batch["state"].is_object() {
            state = batch["state"].clone()
        }
        events.extend_from_slice(rows(&batch["events"]));
        for change in rows(&batch["entries"]) {
            let card = &change["entry"];
            if change["kind"] == "upsert" {
                cards.insert(text(&card["id"]), card.clone());
            } else if let Some(card) = cards.get_mut(text(&change["id"])) {
                let updated = format!(
                    "{}{}",
                    text(&card["content"]["text"]),
                    text(&change["text"])
                );
                card["content"]["text"] = updated.into();
                for field in ["revision", "source", "updatedAt"] {
                    card[field] = change[field].clone()
                }
            }
        }
        for field in ["history", "oldest", "hasOlder"] {
            if !batch[field].is_null() {
                state[field] = batch[field].clone()
            }
        }
    }
    let mut entries: Vec<_> = cards.into_values().collect();
    entries.sort_by_key(|card| card["position"].as_u64());
    state["entries"] = V::Array(entries);
    state["events"] = V::Array(events);
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_orders_cards_and_applies_appends() {
        let page = json!({"batches":[{"more":true,"state":{"chat":{"id":"a"}},"entries":[
            {"kind":"upsert","entry":{"position":2,"id":"a","content":{"text":"Hello"}}},
            {"kind":"upsert","entry":{"position":1,"id":"b"}}]},
            {"more":false,"entries":[{"kind":"append","id":"a","text":"!","revision":4}]}]});
        let state = opening_snapshot(&page).unwrap();
        assert_eq!(state["entries"][1]["content"]["text"], "Hello!");
        assert_eq!(state["entries"][1]["revision"], 4);
        assert!(opening_snapshot(&json!({"batches":[{"more":true}]})).is_err());
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[test]
    fn installation_routes_cannot_leave_the_active_installation() {
        let mut api = Api::new(Url::parse("https://example.test/").unwrap());
        assert!(api.request("GET", "/chats").is_err());
        let account = api
            .request("POST", "/account/email-code")
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(account.url().path(), "/api/account/email-code");
        api.installation = id();
        api.csrf = "fixture".into();
        let request = api.request("POST", "/chats").unwrap().build().unwrap();
        assert_eq!(
            request.url().path(),
            format!("/api/installations/{}/api/chats", api.installation)
        );
        assert_eq!(request.headers()["origin"], "https://example.test");
        assert_eq!(request.headers()["x-csrf-token"], "fixture");
        assert!(api.request("GET", "/../../other/api/chats").is_err());
        assert!(
            api.request("GET", "/%2e%2e/%2e%2e/other/api/chats")
                .is_err()
        );
    }
}

#[cfg(test)]
mod cookie_tests {
    use super::*;

    #[test]
    fn keychain_is_scoped_to_the_origin_and_stores_only_the_beacon_session() {
        let api = Api::new(Url::parse("https://example.test/").unwrap());
        let other = Api::new(Url::parse("https://example.test:3443/").unwrap());
        assert_ne!(api.keychain_id(), other.keychain_id());
        assert!(!api.restore_cookie(b"not-a-session"));
        api.cookies
            .add_cookie_str("theme=light; Path=/", &api.origin);
        assert!(api.session_cookie().is_none());
        let fixture = [b'a'; 64];
        assert!(api.restore_cookie(&fixture));
        assert_eq!(api.session_cookie().as_deref(), Some(fixture.as_slice()));
    }
}
