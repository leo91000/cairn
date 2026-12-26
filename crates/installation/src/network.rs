use crate::error::{Error, Result};
use futures_util::StreamExt;
use serde_json::Value;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

type ClientCache = HashMap<(String, Vec<SocketAddr>), (Instant, reqwest::Client)>;

fn pinned_client(host: &str, addresses: &[SocketAddr]) -> Result<reqwest::Client> {
    static CLIENTS: OnceLock<Mutex<ClientCache>> = OnceLock::new();
    let mut addresses = addresses.to_vec();
    addresses.sort_unstable();
    addresses.dedup();
    let key = (host.to_owned(), addresses);
    let mut clients = CLIENTS
        .get_or_init(Mutex::default)
        .lock()
        .map_err(|_| Error::internal("HTTP client cache unavailable"))?;
    clients.retain(|_, (used, _)| used.elapsed() < Duration::from_secs(60));
    if let Some((used, client)) = clients.get_mut(&key) {
        *used = Instant::now();
        return Ok(client.clone());
    }
    if clients.len() >= 64
        && let Some(oldest) = clients
            .iter()
            .min_by_key(|(_, (used, _))| *used)
            .map(|(key, _)| key.clone())
    {
        clients.remove(&oldest);
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &key.1)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(4)
        .build()
        .map_err(|_| Error::internal("Unable to create MCP HTTP client"))?;
    clients.insert(key, (Instant::now(), client.clone()));
    Ok(client)
}

pub fn private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let n = u32::from(ip);
            [
                (0, 8),
                (0x0a000000, 8),
                (0x64400000, 10),
                (0x7f000000, 8),
                (0xa9fe0000, 16),
                (0xac100000, 12),
                (0xc0a80000, 16),
                (0xc0000000, 24),
                (0xc6120000, 15),
                (0xe0000000, 4),
                (0xf0000000, 4),
            ]
            .iter()
            .any(|(base, bits)| n >> (32 - bits) == base >> (32 - bits))
        }
        IpAddr::V6(ip) => {
            if let Some(ip) = ip.to_ipv4_mapped() {
                return private(IpAddr::V4(ip));
            }
            let bytes = ip.octets();
            ip.is_unspecified()
                || ip.is_loopback()
                || bytes[0] & 0xfe == 0xfc
                || (bytes[0] == 0xfe && bytes[1] & 0xc0 == 0x80)
                || bytes[0] == 0xff
        }
    }
}

fn metadata(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => ip == Ipv4Addr::new(169, 254, 169, 254),
        IpAddr::V6(ip) => {
            ip.to_ipv4_mapped()
                .is_some_and(|ip| metadata(IpAddr::V4(ip)))
                || ip == "fd00:ec2::254".parse::<std::net::Ipv6Addr>().unwrap()
        }
    }
}

pub fn is_event_stream(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("text/event-stream"))
}

pub struct Response {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub bytes: Vec<u8>,
    pub private_network: bool,
}

impl Response {
    pub fn json(&self) -> Result<Value> {
        serde_json::from_slice(&self.bytes)
            .map_err(|_| Error::bad_gateway("The endpoint returned invalid JSON."))
    }
}

pub async fn fetch(
    url: &str,
    method: reqwest::Method,
    headers: reqwest::header::HeaderMap,
    body: Option<Vec<u8>>,
    allow_private: bool,
) -> Result<Response> {
    fetch_with_response_limit(url, method, headers, body, allow_private, None, |_, _| None).await
}

struct Endpoint {
    url: url::Url,
    hostname: String,
    addresses: Vec<SocketAddr>,
}

async fn endpoint(url: &str) -> Result<Endpoint> {
    let url = url::Url::parse(url).map_err(|_| Error::bad("Unsupported MCP endpoint."))?;
    if !["https", "http"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::bad("Unsupported MCP endpoint."));
    }
    let hostname = url
        .host_str()
        .ok_or_else(|| Error::bad("Unsupported MCP endpoint."))?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = url.port_or_known_default().unwrap();
    let addresses = if let Ok(ip) = hostname.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::net::lookup_host((hostname.as_str(), port))
            .await
            .map_err(|_| Error::bad_gateway("Unable to resolve MCP endpoint."))?
            .collect::<Vec<_>>()
    };
    Ok(Endpoint {
        url,
        hostname,
        addresses,
    })
}

fn needs_private_network(url: &url::Url, addresses: &[SocketAddr]) -> bool {
    url.scheme() != "https" || addresses.iter().any(|a| private(a.ip()))
}

pub(crate) const PRIVATE_NETWORK_DISABLED: &str =
    "Private network access is disabled for this connection.";

const PRIVATE_NETWORK_CODE: &str = "mcp-private-network-disabled";

pub(crate) fn private_network_disabled() -> Error {
    Error::coded(400, PRIVATE_NETWORK_CODE, PRIVATE_NETWORK_DISABLED)
}

pub(crate) fn requires_private_network(error: &Error) -> bool {
    error.code.as_deref() == Some(PRIVATE_NETWORK_CODE)
}

/// Whether connecting to `url` requires private network access: plain HTTP,
/// or a name that resolves to a private address.
pub(crate) async fn private_endpoint(url: &str) -> Result<bool> {
    let resolved = tokio::time::timeout(Duration::from_secs(10), endpoint(url))
        .await
        .map_err(|_| Error::gateway_timeout("MCP endpoint timed out."))??;
    if resolved.addresses.iter().any(|a| metadata(a.ip())) {
        return Err(Error::bad("Instance metadata endpoints are unavailable."));
    }
    Ok(needs_private_network(&resolved.url, &resolved.addresses))
}

pub(crate) async fn fetch_with_response_limit(
    url: &str,
    method: reqwest::Method,
    headers: reqwest::header::HeaderMap,
    body: Option<Vec<u8>>,
    allow_private: bool,
    response_limit: Option<usize>,
    on_headers: impl FnOnce(u16, &reqwest::header::HeaderMap) -> Option<Duration> + Send,
) -> Result<Response> {
    const MAX_RESPONSE: usize = 8 * 1024 * 1024;
    tokio::time::timeout(Duration::from_secs(60), async {
        let Endpoint {
            url,
            hostname,
            addresses,
        } = endpoint(url).await?;
        if addresses.is_empty() {
            return Err(Error::bad_gateway("Unable to resolve MCP endpoint."));
        }
        if addresses.iter().any(|a| metadata(a.ip())) {
            return Err(Error::bad("Instance metadata endpoints are unavailable."));
        }
        let private_network = needs_private_network(&url, &addresses);
        if !allow_private && private_network {
            return Err(private_network_disabled());
        }
        // DNS and network policy are checked on every request, before consulting
        // the pool. Connections are reusable only for the same validated IP set.
        let client = pinned_client(&hostname, &addresses)?;
        let request_id = body
            .as_ref()
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
            .and_then(|value| value.get("id").cloned());
        let mut request = client.request(method, url).headers(headers);
        if let Some(body) = body {
            request = request.body(body);
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::bad_gateway("Could not connect to the MCP endpoint."))?;
        if response.status().is_redirection() {
            return Err(Error::bad(
                "The endpoint redirects. Configure its final URL.",
            ));
        }
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body_limit = on_headers(status, &headers);
        if response_limit.is_some() && matches!(status, 401 | 403) {
            // Discovery uses the status and does not need an error document.
            return Ok(Response {
                status,
                headers,
                bytes: Vec::new(),
                private_network,
            });
        }
        let sse_id = request_id.filter(|_| is_event_stream(&headers));
        let read_body = async {
            let mut bytes = Vec::new();
            let mut detector = crate::mcp_client::SseReplyDetector::default();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk =
                    chunk.map_err(|_| Error::bad_gateway("MCP response ended unexpectedly."))?;
                if chunk.len()
                    > response_limit
                        .unwrap_or(MAX_RESPONSE)
                        .min(MAX_RESPONSE)
                        .saturating_sub(bytes.len())
                {
                    if response_limit.is_some() {
                        return Err(Error::too_large(
                            "MCP response exceeds the background byte limit.",
                        ));
                    }
                    return Err(Error::bad_gateway("MCP response exceeds 8 MB."));
                }
                bytes.extend_from_slice(&chunk);
                if sse_id
                    .as_ref()
                    .is_some_and(|id| detector.has_reply(&bytes, id))
                {
                    break;
                }
            }
            Ok(bytes)
        };
        let bytes = if let Some(limit) = body_limit {
            tokio::time::timeout(limit, read_body)
                .await
                .map_err(|_| Error::gateway_timeout("MCP response body timed out."))??
        } else {
            read_body.await?
        };
        Ok(Response {
            status,
            headers,
            bytes,
            private_network,
        })
    })
    .await
    .map_err(|_| Error::gateway_timeout("MCP endpoint timed out."))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};

    #[test]
    fn event_stream_requires_the_exact_case_insensitive_media_type() {
        let mut headers = HeaderMap::new();
        assert!(!is_event_stream(&headers));
        for (value, expected) in [
            ("text/event-stream", true),
            ("Text/Event-Stream ; charset=utf-8", true),
            ("text/event-stream-other", false),
            ("application/json; type=text/event-stream", false),
        ] {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(value));
            assert_eq!(is_event_stream(&headers), expected, "{value}");
        }
    }
}
