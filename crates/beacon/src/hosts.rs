//! All installation origins belong to Beacon; no user-controlled site may share this domain.
use crate::{ApiError, cookie_token, html::escape_html};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use sqlx_core::query_as::query_as;
use sqlx_postgres::PgPool;
use url::Url;

#[derive(Clone)]
pub struct InstallationHosts {
    origin: String,
    root: Option<Url>,
    enabled: bool,
    service_labels: Vec<String>,
}

#[derive(Clone)]
pub(crate) enum BrowserHost {
    Central,
    PreviousAddress,
    Installation { id: String },
}

// Keep service, account, infrastructure and mail endpoints out of the wildcard
// namespace, including names a deployment may add later.
const RESERVED: &[&str] = &[
    "about",
    "abuse",
    "account",
    "accounts",
    "admin",
    "alpha",
    "android",
    "api",
    "app",
    "artifacts",
    "assets",
    "auth",
    "authentication",
    "authn",
    "authorize",
    "autoconfig",
    "autodiscover",
    "beacon",
    "beta",
    "billing",
    "blog",
    "bounce",
    "cairn",
    "callbacks",
    "cdn",
    "cdn1",
    "claim",
    "community",
    "console",
    "contact",
    "control",
    "dashboard",
    "db",
    "demo",
    "dev",
    "developer",
    "developers",
    "direct",
    "dns",
    "docs",
    "download",
    "downloads",
    "email",
    "events",
    "files",
    "forum",
    "ftp",
    "gateway",
    "git",
    "github",
    "grafana",
    "health",
    "healthz",
    "help",
    "home",
    "hooks",
    "images",
    "imap",
    "install",
    "install-api",
    "internal",
    "ipv4",
    "ipv6",
    "jobs",
    "lab",
    "labs",
    "legal",
    "local",
    "localhost",
    "login",
    "logs",
    "mail",
    "manager",
    "mcp",
    "media",
    "metrics",
    "mobile",
    "monitor",
    "mta-sts",
    "mx",
    "mx1",
    "mx2",
    "news",
    "node",
    "nodes",
    "notifications",
    "ns",
    "ns1",
    "ns2",
    "oauth",
    "oidc",
    "ops",
    "packages",
    "passkeys",
    "plugins",
    "pop",
    "pop3",
    "portal",
    "postgres",
    "postmaster",
    "preview",
    "privacy",
    "private",
    "prod",
    "production",
    "prometheus",
    "proxy",
    "public",
    "push",
    "redis",
    "registry",
    "relay",
    "release",
    "releases",
    "resend",
    "s3",
    "sandbox",
    "sandbox-api",
    "security",
    "send",
    "server",
    "settings",
    "share",
    "shop",
    "signin",
    "signup",
    "smtp",
    "socket",
    "ssh",
    "sso",
    "stage",
    "staging",
    "static",
    "status",
    "storage",
    "stun",
    "support",
    "test",
    "traefik",
    "tunnel",
    "turn",
    "turnserver",
    "update",
    "updates",
    "upload",
    "uploads",
    "vpn",
    "web",
    "webhooks",
    "webmail",
    "wpad",
    "ws",
    "wss",
    "www",
    "www1",
    "www2",
];

fn valid_label(slug: &str) -> bool {
    (1..=63).contains(&slug.len())
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && !slug.starts_with("xn--")
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl InstallationHosts {
    /// Reserve the label beneath our wildcard for endpoints hosted in this zone.
    pub fn reserve_service_host(&mut self, hostname: &str) {
        let Some(root) = self.root.as_ref().and_then(Url::domain) else {
            return;
        };
        let host = hostname.trim_end_matches('.').to_ascii_lowercase();
        if let Some(prefix) = host.strip_suffix(&format!(".{root}"))
            && let Some(label) = prefix.rsplit('.').next()
        {
            self.service_labels.push(label.to_owned());
        }
    }

    /// The delivery API and verified sender can use different domains.
    pub fn reserve_sender(&mut self, from: &str) {
        if let Some((_, domain)) = from.rsplit_once('@') {
            self.reserve_service_host(domain.trim().trim_end_matches('>').trim());
        }
    }

    pub fn reserve_endpoint(&mut self, endpoint: &str) {
        let url = match endpoint.strip_prefix("stun:") {
            Some(address) => Url::parse(&format!("https://{}", address.trim_start_matches('/'))),
            None => Url::parse(endpoint),
        };
        if let Ok(url) = url {
            if url.scheme() == "mailto" {
                self.reserve_sender(url.path());
            } else if let Some(domain) = url.domain() {
                self.reserve_service_host(domain);
            }
        }
    }

    pub(crate) fn validate_subdomain(&self, slug: &str) -> Result<(), ApiError> {
        let root = self.root.as_ref().and_then(Url::domain).unwrap_or_default();
        if !valid_label(slug) || slug.len() + 1 + root.len() > 253 {
            return Err(ApiError::Http(
                StatusCode::BAD_REQUEST,
                "Use 1–63 lowercase letters, digits or internal hyphens. The xn-- prefix is reserved.",
            ));
        }

        // A legacy /installations/{uuid} link must always select the UUID.
        if RESERVED.contains(&slug)
            || self.service_labels.iter().any(|label| label == slug)
            || uuid::Uuid::try_parse(slug).is_ok()
        {
            return Err(ApiError::Http(
                StatusCode::BAD_REQUEST,
                "This subdomain is reserved.",
            ));
        }
        Ok(())
    }

    pub fn new(origin: &str, enabled: bool) -> Result<Self, String> {
        let root = Url::parse(origin).map_err(|_| "Invalid Beacon origin")?;
        let host = root.host_str().ok_or("Invalid Beacon hostname")?;
        if enabled && (root.domain().is_none() || !host.contains('.')) {
            return Err("Installation subdomains require a DNS hostname; use cairn.localhost for local development".into());
        }
        if enabled
            && root.scheme() != "https"
            && !(root.scheme() == "http" && host.ends_with(".localhost"))
        {
            return Err("Installation subdomains require HTTPS (HTTP .localhost is allowed for development)".into());
        }
        if root.path() != "/"
            || root.query().is_some()
            || root.fragment().is_some()
            || !root.username().is_empty()
            || root.password().is_some()
        {
            return Err("Use a Beacon origin without a path or credentials".into());
        }
        Ok(Self {
            origin: root.origin().ascii_serialization(),
            root: Some(root),
            enabled,
            service_labels: Vec::new(),
        })
    }

    pub(crate) fn disabled(origin: &str) -> Self {
        Self {
            origin: origin.into(),
            root: Url::parse(origin).ok(),
            enabled: false,
            service_labels: Vec::new(),
        }
    }

    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn shell(&self, html: &str) -> String {
        self.shell_with_posthog(html, None)
    }

    pub fn shell_with_posthog(&self, html: &str, posthog_key: Option<&str>) -> String {
        let posthog = posthog_key
            .filter(|value| !value.is_empty())
            .map(|value| format!(" data-posthog-key=\"{}\"", escape_html(value)))
            .unwrap_or_default();

        html.replacen(
            "id=\"app\"",
            &format!(
                "id=\"app\" data-beacon-origin=\"{}\" data-beacon-subdomains=\"{}\"{posthog}",
                escape_html(&self.origin),
                self.enabled,
            ),
            1,
        )
    }

    /// Apply to the complete server, including the app shell and static files.
    /// The API applies the same guard when used separately by library clients.
    pub fn layer(&self, router: Router, pool: PgPool) -> Router {
        router.layer(middleware::from_fn_with_state((self.clone(), pool), guard))
    }

    fn request_origin(&self, headers: &HeaderMap) -> Option<Url> {
        let root = self.root.as_ref()?;
        let authority = headers.get(header::HOST)?.to_str().ok()?;
        if headers.get_all(header::HOST).iter().count() != 1
            || authority.contains(['%', '@', '/', '\\', '?', '#'])
            || authority.bytes().any(|b| b.is_ascii_whitespace())
        {
            return None;
        }
        let candidate = Url::parse(&format!("{}://{authority}", root.scheme())).ok()?;
        if candidate.path() != "/"
            || candidate.query().is_some()
            || candidate.fragment().is_some()
            || !candidate.username().is_empty()
            || candidate.password().is_some()
            || candidate.port_or_known_default() != root.port_or_known_default()
        {
            return None;
        }
        Some(candidate)
    }

    pub(crate) fn central(&self, headers: &HeaderMap) -> bool {
        !self.enabled
            || self
                .request_origin(headers)
                .is_some_and(|url| url.origin().ascii_serialization() == self.origin)
    }

    fn slug(&self, origin: &Url) -> Option<String> {
        let suffix = format!(".{}", self.root.as_ref()?.host_str()?);
        let slug = origin.host_str()?.strip_suffix(&suffix)?;
        valid_label(slug).then(|| slug.into())
    }

    pub(crate) fn allows_origin(&self, headers: &HeaderMap) -> bool {
        let expected = if self.enabled {
            self.request_origin(headers)
                .map(|url| url.origin().ascii_serialization())
        } else {
            Some(self.origin.clone())
        };
        if headers.get_all(header::ORIGIN).iter().count() != 1 {
            return false;
        }
        headers
            .get(header::ORIGIN)
            .and_then(|origin| origin.to_str().ok())
            == expected.as_deref()
    }

    pub(crate) fn cookie(&self, token: &str, max_age: i64, domain: bool) -> String {
        let secure = if self.origin.starts_with("https://") {
            "; Secure"
        } else {
            ""
        };
        let scope = if domain
            && self
                .root
                .as_ref()
                .and_then(Url::domain)
                .is_some_and(|host| host.contains('.'))
        {
            format!(
                "; Domain={}",
                self.root.as_ref().and_then(Url::host_str).unwrap_or("")
            )
        } else {
            String::new()
        };
        format!(
            "cairn_session={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}{scope}"
        )
    }

    pub(crate) fn session_cookies(&self, token: &str, max_age: i64) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_str(&self.cookie(token, max_age, self.enabled))
                .expect("validated cookie"),
        );
        headers
    }
}

async fn resolve_slug(pool: &PgPool, slug: &str) -> Result<Option<(String, String)>, ApiError> {
    Ok(query_as(
        "SELECT i.id, i.slug FROM installation_slugs s
         JOIN installations i ON i.id = s.installation_id
         WHERE s.slug = $1 AND i.owner_id IS NOT NULL",
    )
    .bind(slug)
    .fetch_optional(pool)
    .await?)
}

// Redirects may change or reverse. Omitting a fragment preserves the browser's own.
fn redirect(destination: &str) -> Response {
    let mut response = axum::response::Redirect::temporary(destination).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn guard(
    State((hosts, pool)): State<(InstallationHosts, PgPool)>,
    mut request: Request,
    next: Next,
) -> Response {
    if (!hosts.enabled
        && !hosts
            .root
            .as_ref()
            .and_then(Url::domain)
            .is_some_and(|host| host.contains('.')))
        || request.uri().path() == "/health"
        || request.extensions().get::<BrowserHost>().is_some()
    {
        return next.run(request).await;
    }
    if let Some(authority) = request.uri().authority() {
        let authority = authority.as_str().to_owned();
        if let Some(host) = request.headers().get(header::HOST) {
            if !host.as_bytes().eq_ignore_ascii_case(authority.as_bytes()) {
                return ApiError::Http(
                    StatusCode::MISDIRECTED_REQUEST,
                    "Conflicting Beacon hostname",
                )
                .into_response();
            }
        } else {
            match HeaderValue::from_str(&authority) {
                Ok(value) => {
                    request.headers_mut().insert(header::HOST, value);
                }
                Err(_) => {
                    return ApiError::Http(
                        StatusCode::MISDIRECTED_REQUEST,
                        "Invalid Beacon hostname",
                    )
                    .into_response();
                }
            }
        }
    }
    let Some(origin) = hosts.request_origin(request.headers()) else {
        return ApiError::Http(StatusCode::MISDIRECTED_REQUEST, "Unknown Beacon hostname")
            .into_response();
    };
    let path = request.uri().path();
    let navigation = matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) && !path.starts_with("/api/")
        && !path.starts_with("/oauth/")
        && !matches!(
            path,
            "/api" | "/oauth" | "/mcp" | "/sw.js" | "/browser/drafts"
        );
    let resource = request
        .uri()
        .path_and_query()
        .map_or("/", |part| part.as_str());
    let context = if origin.origin().ascii_serialization() == hosts.origin {
        // Keep legacy links on the central origin for the usual account check
        // and browser draft transfer before the app opens the current host.
        if navigation && let Some(rest) = path.strip_prefix("/installations/") {
            let key = rest.split('/').next().unwrap_or_default();
            if valid_label(key) && uuid::Uuid::try_parse(key).is_err() {
                match resolve_slug(&pool, key).await {
                    Ok(Some((_, current))) if current != key => {
                        let suffix = &resource["/installations/".len() + key.len()..];
                        return redirect(&format!(
                            "{}/installations/{current}{suffix}",
                            hosts.origin
                        ));
                    }
                    Err(error) => return error.into_response(),
                    _ => {}
                }
            }
        }
        BrowserHost::Central
    } else {
        let Some(slug) = hosts.slug(&origin) else {
            return ApiError::Http(StatusCode::MISDIRECTED_REQUEST, "Unknown Beacon hostname")
                .into_response();
        };
        let (id, current) = match resolve_slug(&pool, &slug).await {
            Ok(Some(row)) => row,
            Ok(None) => {
                return ApiError::Http(StatusCode::NOT_FOUND, "Installation not found")
                    .into_response();
            }
            Err(error) => return error.into_response(),
        };
        let session_action = matches!(
            (request.method(), path),
            (&axum::http::Method::GET, "/api/installations")
                | (&axum::http::Method::POST, "/api/account/logout")
        );
        if hosts.enabled && slug == current {
            BrowserHost::Installation { id }
        } else if hosts.enabled && session_action {
            // Open tabs can still detect expiry and sign out. Both routes run
            // the normal cookie, origin and session checks on the original host.
            BrowserHost::PreviousAddress
        } else if !navigation {
            return ApiError::Http(StatusCode::NOT_FOUND, "Installation not found").into_response();
        } else if !hosts.enabled {
            return redirect(&format!(
                "{}/installations/{current}{resource}",
                hosts.origin
            ));
        } else {
            let root = hosts.root.as_ref().expect("configured origin");
            return redirect(&format!(
                "{}://{current}.{}{resource}",
                root.scheme(),
                root.authority()
            ));
        }
    };
    if let BrowserHost::Installation { id, .. } = &context {
        if let Some(rest) = path.strip_prefix("/api/installations/") {
            let key = rest.split('/').next().unwrap_or("");
            if !matches!(key, "claim-code" | "device-claim") && key != id {
                return ApiError::Http(StatusCode::NOT_FOUND, "Installation not found")
                    .into_response();
            }
        }
        let central_account = path.starts_with("/api/mcp/")
            || path.starts_with("/api/account/passkeys/")
            || path.starts_with("/api/account/oauth/")
            || path.starts_with("/api/account/reauth/")
            || path.starts_with("/api/account/notifications")
            || matches!(
                path,
                "/api/account/email-code"
                    | "/api/account/verify"
                    | "/api/account/methods/remove"
                    | "/api/account/delete"
            );
        if central_account
            || path.starts_with("/api/relay/")
            || path.starts_with("/oauth/")
            || path.starts_with("/api/public/")
            || path == "/mcp"
            || path == "/sw.js"
        {
            return ApiError::Http(
                StatusCode::NOT_FOUND,
                "Use the central Cairn account origin",
            )
            .into_response();
        }
    }
    let transfer = request.uri().path() == "/browser/drafts"
        && matches!(&context, BrowserHost::Installation { .. });
    // Session credentials never travel through a URL or an additional session record.
    // Duplicate cookies with different values must not select an ambiguous identity.
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let token = cookie_token(request.headers(), "cairn_session");
    if cookies
        .split(';')
        .filter_map(|part| part.trim().strip_prefix("cairn_session="))
        .any(|other| other != token)
    {
        let mut response = ApiError::Http(
            StatusCode::UNAUTHORIZED,
            "Ambiguous session cookies. Sign in again.",
        )
        .into_response();
        for value in hosts.session_cookies("", 0).get_all(header::SET_COOKIE) {
            response
                .headers_mut()
                .append(header::SET_COOKIE, value.clone());
        }
        return response;
    }
    request.extensions_mut().insert(context);
    let mut response = next.run(request).await;
    if transfer {
        response.headers_mut().remove(header::X_FRAME_OPTIONS);
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_str(&format!("frame-ancestors {}", hosts.origin))
                .expect("validated origin"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployed_endpoints_reserve_only_our_own_dns_namespace() {
        let mut hosts = InstallationHosts::new("https://cairn.build", true).unwrap();
        hosts.reserve_sender("Cairn <login@transactional.cairn.build>");
        hosts.reserve_sender("login@outbound.cairn.build");
        hosts.reserve_sender("login@outside.test");
        hosts.reserve_endpoint("https://operator-contact.cairn.build/help");
        hosts.reserve_endpoint("mailto:ops@notify-admin.cairn.build");
        hosts.reserve_endpoint("mailto:ops@remote.example");
        // The local bind address and advertised STUN URL can differ.
        hosts.reserve_endpoint("stun:ice-bind.cairn.build:3478");
        hosts.reserve_endpoint("stun:Ice-West.cairn.build:3478");
        hosts.reserve_endpoint("https://send-eu.cairn.build./emails");
        hosts.reserve_endpoint("https://oauth.identity.cairn.build/login");
        hosts.reserve_endpoint("stun:west.other.test:3478");
        hosts.reserve_endpoint("https://other.cairn.build.example/");
        for name in [
            "ice-bind",
            "ice-west",
            "send-eu",
            "identity",
            "transactional",
            "outbound",
            "operator-contact",
            "notify-admin",
        ] {
            assert!(hosts.validate_subdomain(name).is_err());
        }
        for name in ["west", "other", "outside", "remote"] {
            assert!(hosts.validate_subdomain(name).is_ok());
        }
    }

    #[test]
    fn only_unambiguous_dns_labels_can_be_chosen() {
        let hosts = InstallationHosts::new("https://cairn.build", true).unwrap();
        for slug in ["a", "123", "leo", "a--b", &"z".repeat(63)] {
            assert!(hosts.validate_subdomain(slug).is_ok());
        }
        for slug in [
            "",
            "-a",
            "a-",
            "a.b",
            "Léo",
            "leo ",
            "xn--bcher-kva",
            "a_b",
            "00000000-0000-4000-8000-000000000001",
            &"z".repeat(64),
        ] {
            assert!(hosts.validate_subdomain(slug).is_err(), "{slug}");
        }
        for slug in [
            "www", "api", "install", "beacon", "admin", "mcp", "relay", "stun", "status", "docs",
            "app", "mail", "send", "traefik",
        ] {
            assert!(hosts.validate_subdomain(slug).is_err(), "{slug}");
        }
    }

    #[test]
    fn shared_cookie_preserves_the_native_cookie_contract() {
        let shared = InstallationHosts::new("https://cairn.build", true).unwrap();
        let headers = shared.session_cookies("session-token", 123);
        let cookies: Vec<_> = headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect();
        assert_eq!(cookies.len(), 1);
        assert!(cookies[0].starts_with("cairn_session=session-token;"));
        for attribute in [
            "HttpOnly",
            "Secure",
            "SameSite=Lax",
            "Max-Age=123",
            "Domain=cairn.build",
        ] {
            assert!(cookies[0].contains(attribute));
        }
    }
}
