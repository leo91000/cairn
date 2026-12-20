use super::*;
use axum::{
    body::Bytes,
    extract::{Path, RawQuery},
};
use std::{
    env,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, oneshot};
use url::Url;

pub const DEFAULT_POSTHOG_HOST: &str = "https://eu.i.posthog.com";

const QUEUE_CAPACITY: usize = 1024;
const BATCH_SIZE: usize = 25;
const FLUSH_INTERVAL: Duration = Duration::from_secs(2);
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PROXY_RESPONSE_BYTES: usize = 4096;

#[derive(Clone, Default)]
pub struct PostHog {
    inner: Option<Arc<PostHogInner>>,
}

struct PostHogInner {
    api_key: String,
    host: String,
    client: reqwest::Client,
    sender: mpsc::Sender<Command>,
}

enum Command {
    Event(Value),
    Flush(oneshot::Sender<()>),
}

impl PostHog {
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    pub fn from_env(loopback: bool) -> Result<Self, String> {
        let key = env::var("CAIRN_BEACON_POSTHOG_KEY")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());

        let Some(api_key) = key else {
            return Ok(Self::disabled());
        };

        let host = env::var("CAIRN_BEACON_POSTHOG_HOST")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_POSTHOG_HOST.to_owned());

        Self::with_policy(&api_key, &host, loopback)
    }

    pub fn new(api_key: &str, host: &str) -> Result<Self, String> {
        Self::with_policy(api_key, host, true)
    }

    fn with_policy(api_key: &str, host: &str, allow_loopback_http: bool) -> Result<Self, String> {
        let api_key = api_key.trim().to_owned();
        if api_key.is_empty()
            || api_key.len() > 256
            || api_key
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
        {
            return Err("Invalid CAIRN_BEACON_POSTHOG_KEY".into());
        }

        let parsed = Url::parse(host.trim()).map_err(|_| "Invalid CAIRN_BEACON_POSTHOG_HOST")?;
        let is_loopback = parsed
            .host_str()
            .is_some_and(|name| matches!(name, "localhost" | "127.0.0.1" | "::1" | "[::1]"));
        let scheme_allowed = parsed.scheme() == "https"
            || (allow_loopback_http && is_loopback && parsed.scheme() == "http");
        if !scheme_allowed
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(
                "CAIRN_BEACON_POSTHOG_HOST must be an HTTPS origin (HTTP only on loopback in development)"
                    .into(),
            );
        }

        let normalized_host = parsed.as_str().trim_end_matches('/').to_owned();
        let client = reqwest::Client::builder()
            .timeout(UPSTREAM_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "Could not configure PostHog HTTP client")?;

        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let worker_client = client.clone();
        let worker_key = api_key.clone();
        let worker_host = normalized_host.clone();
        tokio::spawn(run_worker(worker_client, worker_key, worker_host, receiver));

        Ok(Self {
            inner: Some(Arc::new(PostHogInner {
                api_key,
                host: normalized_host,
                client,
                sender,
            })),
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    pub fn host(&self) -> Option<&str> {
        self.inner.as_deref().map(|inner| inner.host.as_str())
    }

    pub fn public_key(&self) -> Option<&str> {
        self.inner.as_deref().map(|inner| inner.api_key.as_str())
    }

    pub(crate) fn client_config(&self) -> Option<Value> {
        self.public_key().map(|api_key| {
            json!({
                "apiKey": api_key,
                "host": "/api/account/analytics/posthog",
            })
        })
    }

    pub(crate) fn capture(
        &self,
        headers: &HeaderMap,
        distinct_id: &str,
        event: &'static str,
        properties: Value,
    ) {
        if !analytics_allowed(headers) {
            return;
        }
        self.capture_system(distinct_id, event, properties);
    }

    pub(crate) fn capture_system(&self, distinct_id: &str, event: &'static str, properties: Value) {
        let Some(inner) = &self.inner else {
            return;
        };
        if distinct_id.is_empty() {
            return;
        }

        let mut merged = match properties {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        merged.insert("$lib".into(), Value::String("cairn-beacon".into()));
        merged.insert("source".into(), Value::String("beacon".into()));

        let payload = json!({
            "event": event,
            "distinct_id": distinct_id,
            "properties": Value::Object(merged),
            "timestamp": utc_rfc3339(SystemTime::now()),
        });
        let _ = inner.sender.try_send(Command::Event(payload));
    }

    pub(crate) fn identify(
        &self,
        headers: &HeaderMap,
        account_id: &str,
        email: &str,
        extra_set: Value,
    ) {
        if !analytics_allowed(headers) {
            return;
        }
        let mut person = match extra_set {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        person.insert("email".into(), Value::String(email.to_owned()));

        self.capture_system(
            account_id,
            "$identify",
            json!({
                "$set": Value::Object(person),
            }),
        );
    }

    pub async fn flush(&self) {
        let Some(inner) = &self.inner else {
            return;
        };
        let (tx, rx) = oneshot::channel();
        if inner.sender.send(Command::Flush(tx)).await.is_ok() {
            let _ = tokio::time::timeout(UPSTREAM_TIMEOUT + Duration::from_secs(1), rx).await;
        }
    }
}

pub(crate) fn analytics_allowed(headers: &HeaderMap) -> bool {
    for raw in headers.get_all(header::COOKIE) {
        let Ok(cookie_header) = raw.to_str() else {
            continue;
        };
        for pair in cookie_header.split(';') {
            if let Some((name, value)) = pair.trim().split_once('=')
                && name.trim() == "cairn_analytics"
                && value.trim() == "false"
            {
                return false;
            }
        }
    }
    for value in headers.get_all("x-cairn-analytics-opt-out") {
        if value.to_str().ok().map(str::trim) == Some("1") {
            return false;
        }
    }
    true
}

async fn run_worker(
    client: reqwest::Client,
    api_key: String,
    host: String,
    mut receiver: mpsc::Receiver<Command>,
) {
    let endpoint = format!("{host}/batch/");
    let mut batch: Vec<Value> = Vec::with_capacity(BATCH_SIZE);
    let mut interval = tokio::time::interval(FLUSH_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            command = receiver.recv() => {
                match command {
                    Some(Command::Event(event)) => {
                        batch.push(event);
                        if batch.len() >= BATCH_SIZE {
                            send_batch(&client, &endpoint, &api_key, &mut batch).await;
                        }
                    }
                    Some(Command::Flush(reply)) => {
                        send_batch(&client, &endpoint, &api_key, &mut batch).await;
                        let _ = reply.send(());
                    }
                    None => {
                        send_batch(&client, &endpoint, &api_key, &mut batch).await;
                        break;
                    }
                }
            }
            _ = interval.tick() => {
                if !batch.is_empty() {
                    send_batch(&client, &endpoint, &api_key, &mut batch).await;
                }
            }
        }
    }
}

async fn send_batch(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: &str,
    batch: &mut Vec<Value>,
) {
    if batch.is_empty() {
        return;
    }
    let events = std::mem::take(batch);
    let body = json!({
        "api_key": api_key,
        "batch": events,
    });
    match client.post(endpoint).json(&body).send().await {
        Ok(response) if response.status().is_success() => {}
        Ok(response) => {
            tracing::debug!(status = %response.status(), "PostHog batch delivery rejected");
        }
        Err(_) => {
            tracing::debug!("PostHog batch delivery failed");
        }
    }
}

fn allowed_proxy_path(path: &str) -> Option<&'static str> {
    match path.trim_start_matches('/') {
        "i/v0/e" => Some("i/v0/e"),
        "i/v0/e/" => Some("i/v0/e/"),
        "e" => Some("e"),
        "e/" => Some("e/"),
        "batch" => Some("batch"),
        "batch/" => Some("batch/"),
        "capture" => Some("capture"),
        "capture/" => Some("capture/"),
        _ => None,
    }
}

fn sanitize_proxy_query(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        let allowed_key = matches!(
            key.as_ref(),
            "v" | "ver" | "ip" | "_" | "compression" | "beacon"
        );
        let allowed_value = value.len() <= 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
        if allowed_key && allowed_value {
            serializer.append_pair(&key, &value);
        }
    }
    serializer.finish()
}

pub(super) async fn proxy(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(path): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let Some(inner) = &service.posthog.inner else {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Analytics endpoint not found",
        ));
    };
    if !analytics_allowed(&headers) {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let Some(target_path) = allowed_proxy_path(&path) else {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Analytics endpoint not found",
        ));
    };

    consume_limit(
        &service.pool,
        &format!("analytics:{}", network::rate_limit_address(peer.ip())),
        120,
    )
    .await?;

    let query = sanitize_proxy_query(raw_query.as_deref());
    let target = if query.is_empty() {
        format!("{}/{target_path}", inner.host)
    } else {
        format!("{}/{target_path}?{query}", inner.host)
    };

    let mut request = inner.client.post(&target);

    if let Some(content_type) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.len() <= 128)
    {
        request = request.header(header::CONTENT_TYPE, content_type);
    } else {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }

    if let Some(encoding) = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .filter(|value| matches!(*value, "gzip" | "gzip-js"))
    {
        request = request.header(header::CONTENT_ENCODING, encoding);
    }

    if let Some(accept) = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.len() <= 128)
    {
        request = request.header(header::ACCEPT, accept);
    }

    if let Some(user_agent) = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.len() <= 512)
    {
        request = request.header(header::USER_AGENT, user_agent);
    }

    request = request.header("x-forwarded-for", peer.ip().to_string());

    let Ok(upstream) = request.body(body).send().await else {
        return Err(ApiError::Http(
            StatusCode::BAD_GATEWAY,
            "Analytics upstream unavailable",
        ));
    };

    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.starts_with("application/json") || value.starts_with("text/plain"))
        .unwrap_or("application/json")
        .to_owned();
    let mut upstream = upstream;
    let mut payload = Vec::new();
    let mut exceeded = false;
    loop {
        match upstream.chunk().await {
            Ok(Some(chunk)) => {
                if payload.len().saturating_add(chunk.len()) > MAX_PROXY_RESPONSE_BYTES {
                    exceeded = true;
                    break;
                }
                payload.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(_) => {
                return Err(ApiError::Http(
                    StatusCode::BAD_GATEWAY,
                    "Analytics upstream error",
                ));
            }
        }
    }
    let bounded = if exceeded {
        Bytes::from_static(br#"{"status":1}"#)
    } else {
        Bytes::from(payload)
    };

    let mut response = (status, bounded).into_response();
    if let Ok(value) = HeaderValue::from_str(&content_type) {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    Ok(response)
}

fn utc_rfc3339(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs();
    let millis = duration.subsec_millis();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_utc_timestamps() {
        assert_eq!(utc_rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let sample = UNIX_EPOCH + Duration::from_millis(1_797_705_000_123);
        assert_eq!(utc_rfc3339(sample), "2026-12-19T18:30:00.123Z");
    }

    #[test]
    fn sanitizes_proxy_paths_and_queries() {
        assert_eq!(allowed_proxy_path("i/v0/e/"), Some("i/v0/e/"));
        assert_eq!(allowed_proxy_path("/batch/"), Some("batch/"));
        assert_eq!(allowed_proxy_path("decide/"), None);
        assert_eq!(allowed_proxy_path("../secret"), None);

        assert_eq!(
            sanitize_proxy_query(Some("ip=0&ver=1.467.1&compression=gzip-js&evil=foo%20bar")),
            "ip=0&ver=1.467.1&compression=gzip-js"
        );
    }

    #[test]
    fn respects_opt_out_cookie_and_header() {
        let mut headers = HeaderMap::new();
        assert!(analytics_allowed(&headers));

        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("cairn_session=abc; cairn_analytics=false"),
        );
        assert!(!analytics_allowed(&headers));

        let mut native_headers = HeaderMap::new();
        native_headers.insert("x-cairn-analytics-opt-out", HeaderValue::from_static("1"));
        assert!(!analytics_allowed(&native_headers));
    }
}
