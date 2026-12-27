//! Separate origin for running HTML deliverables with their scripts.
//!
//! The web viewer frames `{origin}/` with `sandbox="allow-scripts"` and sends the
//! page over `postMessage`. The page then runs in an opaque origin on a different
//! registrable domain, away from Cairn sessions, storage and APIs.

use crate::html::escape_html;
use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use url::Url;

// `sandbox` keeps the page in an opaque origin even if a Cairn page frames it
// without the iframe attribute.
const ARTIFACT_POLICY: &str = "sandbox allow-scripts allow-forms; default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' https: blob: data:; \
style-src 'unsafe-inline' https: data:; font-src https: data:; img-src https: data: blob:; \
media-src https: data: blob:; connect-src https: data: blob:; worker-src blob:; frame-src 'none'; \
object-src 'none'; form-action 'none'; base-uri 'none'";

const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), usb=(), serial=(), hid=(), \
bluetooth=(), payment=(), display-capture=(), clipboard-read=(), publickey-credentials-get=()";

#[derive(Clone, Debug)]
pub struct UserContent {
    origin: Url,
    authority: String,
    page: String,
    policy: HeaderValue,
    shared_page: String,
    shared_policy: HeaderValue,
    secure: bool,
}

impl UserContent {
    /// `origin` serves artifacts; `beacon` and, with installation subdomains, its
    /// direct subdomains are the only pages allowed to frame and feed it.
    ///
    /// The host check rejects the Beacon host and its parents or children. It has no
    /// public suffix list: sibling hosts such as `app.example.com` and
    /// `files.example.com` share a site, so operators must choose another
    /// registrable domain.
    pub fn new(origin: &str, beacon: &str, subdomains: bool) -> Result<Self, String> {
        let origin = parse_origin(origin, "CAIRN_BEACON_USERCONTENT_ORIGIN")?;
        let beacon = parse_origin(beacon, "CAIRN_BEACON_ORIGIN")?;

        // Hosts are matched without their root dot, so compare them that way too.
        let host = origin.host_str().unwrap_or_default().trim_end_matches('.');
        let beacon_host = beacon.host_str().unwrap_or_default().trim_end_matches('.');
        let same_site = host == beacon_host
            || host.ends_with(&format!(".{beacon_host}"))
            || beacon_host.ends_with(&format!(".{host}"));
        if same_site {
            return Err(
                "CAIRN_BEACON_USERCONTENT_ORIGIN must use a registrable domain separate from Beacon"
                    .into(),
            );
        }

        if origin.scheme() != beacon.scheme() {
            return Err("CAIRN_BEACON_USERCONTENT_ORIGIN must use the Beacon scheme".into());
        }

        let beacon_origin = beacon.origin().ascii_serialization();
        let mut ancestors = beacon_origin.clone();
        if subdomains {
            let port = beacon
                .port()
                .map(|port| format!(":{port}"))
                .unwrap_or_default();
            ancestors.push_str(&format!(" {}://*.{beacon_host}{port}", beacon.scheme()));
        }
        let policy =
            HeaderValue::from_str(&format!("{ARTIFACT_POLICY}; frame-ancestors {ancestors}"))
                .map_err(|_| "Invalid Beacon origin for the user content policy")?;

        let authority = match origin.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let authority = normalize(&authority, origin.scheme() == "https");

        Ok(Self {
            secure: origin.scheme() == "https",
            page: loader(&beacon_parents(&beacon_origin, subdomains)),
            // A shared conversation runs in an opaque origin, which `frame-ancestors` cannot
            // name. This loader is as isolated and holds nothing; it only answers its parent
            // frame, so its address alone never shows someone else's page.
            shared_page: loader("const allowed = origin => origin === 'null'"),
            shared_policy: HeaderValue::from_static(ARTIFACT_POLICY),
            origin,
            authority,
            policy,
        })
    }

    pub fn origin(&self) -> String {
        self.origin.origin().ascii_serialization()
    }

    /// Where the page of a shared conversation runs HTML deliverables.
    pub(crate) fn shared_origin(&self) -> String {
        format!("{}/shared", self.origin())
    }

    /// Tell the browser shell where HTML deliverables run.
    pub fn shell(&self, html: &str) -> String {
        shell(html, &self.origin())
    }

    pub(crate) fn shared_shell(&self, html: &str) -> String {
        shell(html, &self.shared_origin())
    }

    /// Answer every request for the user content host before Beacon's own routes,
    /// so no session, API or installation path is reachable from this origin.
    pub fn layer(self, router: Router) -> Router {
        router.layer(middleware::from_fn(move |request: Request, next: Next| {
            let content = self.clone();
            async move {
                if !content.owns(&request) {
                    return next.run(request).await;
                }
                content.respond(&request)
            }
        }))
    }

    /// Reads the host as Beacon's own host guard does: a single `Host` header.
    fn owns(&self, request: &Request) -> bool {
        let mut hosts = request.headers().get_all(header::HOST).iter();
        let (Some(host), None) = (hosts.next(), hosts.next()) else {
            return false;
        };
        host.to_str()
            .is_ok_and(|host| normalize(host, self.secure) == self.authority)
    }

    fn respond(&self, request: &Request) -> Response {
        let head = request.method() == Method::HEAD;
        if !head && request.method() != Method::GET {
            return self.harden(StatusCode::METHOD_NOT_ALLOWED.into_response(), &self.policy);
        }

        let (content_type, body, policy) = match request.uri().path() {
            "/" => ("text/html; charset=utf-8", self.page.clone(), &self.policy),
            "/shared/" => (
                "text/html; charset=utf-8",
                self.shared_page.clone(),
                &self.shared_policy,
            ),
            "/robots.txt" => (
                "text/plain; charset=utf-8",
                "User-agent: *\nDisallow: /\n".into(),
                &self.policy,
            ),
            _ => return self.harden(StatusCode::NOT_FOUND.into_response(), &self.policy),
        };

        let mut response = Response::new(if head {
            Body::empty()
        } else {
            Body::from(body)
        });
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        self.harden(response, policy)
    }

    fn harden(&self, mut response: Response, policy: &HeaderValue) -> Response {
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_SECURITY_POLICY, policy.clone());
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        headers.insert(
            "x-robots-tag",
            HeaderValue::from_static("noindex, nofollow"),
        );
        headers.insert(
            "permissions-policy",
            HeaderValue::from_static(PERMISSIONS_POLICY),
        );
        headers.remove(header::X_FRAME_OPTIONS);
        headers.remove(header::SET_COOKIE);
        if self.secure {
            headers.insert(
                header::STRICT_TRANSPORT_SECURITY,
                HeaderValue::from_static("max-age=31536000"),
            );
        }
        response
    }
}

/// Lowercase, without a trailing root dot or the scheme's default port.
fn normalize(authority: &str, secure: bool) -> String {
    let authority = authority.to_ascii_lowercase();
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (host, Some(port))
        }
        _ => (authority.as_str(), None),
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    let default_port = if secure { "443" } else { "80" };
    match port {
        Some(port) if port != default_port => format!("{host}:{port}"),
        _ => host.to_owned(),
    }
}

fn parse_origin(value: &str, name: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| format!("Invalid {name}"))?;
    let bare = url.path() == "/" && url.query().is_none() && url.fragment().is_none();
    let credentials = !url.username().is_empty() || url.password().is_some();
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() || !bare || credentials
    {
        return Err(format!("{name} must be a bare http(s) origin"));
    }
    Ok(url)
}

fn shell(html: &str, origin: &str) -> String {
    html.replacen(
        "id=\"app\"",
        &format!(
            "id=\"app\" data-usercontent-origin=\"{}\"",
            escape_html(origin)
        ),
        1,
    )
}

/// The loader's `allowed` check for Beacon and, with subdomains, an installation label.
fn beacon_parents(beacon_origin: &str, subdomains: bool) -> String {
    let root = serde_json::to_string(beacon_origin).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"const root = new URL({root})
  const subdomains = {subdomains}
  const allowed = (origin) => {{
    if (origin === root.origin)
      return true
    if (!subdomains)
      return false
    try {{
      const url = new URL(origin)
      const suffix = `.${{root.hostname}}`
      const label = url.hostname.slice(0, -suffix.length)
      return url.protocol === root.protocol && url.port === root.port
        && url.hostname.endsWith(suffix) && /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label)
    }}
    catch {{
      return false
    }}
  }}"#
    )
}

/// The loader accepts one document, only from the Cairn page that framed it, then
/// replaces itself with that document. Its listener disappears with `document.open`.
/// `parents` defines `allowed`, the check on the framing page's origin.
fn loader(parents: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Cairn deliverable</title></head>
<body>
<script>
(() => {{
  {parents}
  let rendered = false
  addEventListener('message', (event) => {{
    const data = event.data
    if (rendered || parent === window || event.source !== parent || !allowed(event.origin))
      return
    if (!data || data.type !== 'cairn:deliverable-render' || typeof data.html !== 'string')
      return
    rendered = true
    document.open()
    document.write(data.html)
    document.close()
  }})
  // The `frame` parameter names this frame to the viewer; a site the frame navigates to cannot
  // know it. A query, not the fragment, which belongs to the page's own anchors and routes.
  if (parent !== window)
    parent.postMessage({{ type: 'cairn:deliverable-ready', frame: new URLSearchParams(location.search).get('frame') || '' }}, '*')
}})()
</script>
</body>
</html>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;

    async fn serve(content: UserContent) -> String {
        let router = content.layer(Router::new().route("/", get(|| async { "beacon" })));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{address}")
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }

    #[test]
    fn rejects_an_origin_on_the_beacon_site() {
        for origin in [
            "https://cairn.build",
            "https://files.cairn.build",
            "https://cairn.build.",
            "https://files.cairn.build.",
            "https://build",
        ] {
            assert!(UserContent::new(origin, "https://cairn.build", true).is_err());
        }
        assert!(
            UserContent::new("http://cairnusercontent.com", "https://cairn.build", true).is_err()
        );
        for origin in [
            "https://cairnusercontent.com/path",
            "https://user@cairnusercontent.com",
            "ftp://cairnusercontent.com",
            "https://cairnusercontent.com/?a=1",
        ] {
            assert!(UserContent::new(origin, "https://cairn.build", true).is_err());
        }
        assert!(
            UserContent::new("https://cairnusercontent.com", "https://cairn.build", true).is_ok()
        );
    }

    #[test]
    fn only_beacon_pages_may_frame_the_loader() {
        let hosted =
            UserContent::new("https://cairnusercontent.com", "https://cairn.build", true).unwrap();
        assert!(
            hosted
                .policy
                .to_str()
                .unwrap()
                .ends_with("frame-ancestors https://cairn.build https://*.cairn.build")
        );

        let central =
            UserContent::new("http://content.test:8080", "http://cairn.test:8080", false).unwrap();
        assert!(
            central
                .policy
                .to_str()
                .unwrap()
                .ends_with("frame-ancestors http://cairn.test:8080")
        );
        assert!(
            central
                .page
                .contains(r#"new URL("http://cairn.test:8080")"#)
        );
        assert!(central.page.contains("const subdomains = false"));
    }

    #[test]
    fn shell_names_the_user_content_origin() {
        let content =
            UserContent::new("https://cairnusercontent.com", "https://cairn.build", true).unwrap();
        assert_eq!(
            content.shell(r#"<div id="app" data-beacon-origin="x"></div>"#),
            r#"<div id="app" data-usercontent-origin="https://cairnusercontent.com" data-beacon-origin="x"></div>"#
        );
    }

    #[tokio::test]
    async fn serves_only_the_loader_on_the_user_content_host() {
        let content = UserContent::new("https://content.test", "https://cairn.test", true).unwrap();
        let base = serve(content).await;
        let client = client();

        let page = client
            .get(format!("{base}/"))
            .header("host", "CONTENT.test")
            .send()
            .await
            .unwrap();
        assert_eq!(page.status(), 200);
        let headers = page.headers().clone();
        assert_eq!(headers["content-type"], "text/html; charset=utf-8");
        let policy = headers["content-security-policy"].to_str().unwrap();
        assert!(policy.starts_with("sandbox allow-scripts allow-forms;"));
        assert!(policy.contains("script-src 'unsafe-inline'"));
        assert!(policy.contains("form-action 'none'"));
        assert_eq!(headers["referrer-policy"], "no-referrer");
        assert_eq!(headers["strict-transport-security"], "max-age=31536000");
        assert!(headers.get("x-frame-options").is_none());
        assert!(
            page.text()
                .await
                .unwrap()
                .contains("cairn:deliverable-render")
        );

        for path in [
            "/api/account/session",
            "/beacon.html",
            "/health",
            "/index.html",
        ] {
            let response = client
                .get(format!("{base}{path}"))
                .header("host", "content.test")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 404, "{path}");
            assert!(response.headers().get("content-security-policy").is_some());
        }

        let post = client
            .post(format!("{base}/"))
            .header("host", "content.test")
            .send()
            .await
            .unwrap();
        assert_eq!(post.status(), 405);
        assert!(post.headers().get("content-security-policy").is_some());

        let robots = client
            .get(format!("{base}/robots.txt"))
            .header("host", "content.test")
            .send()
            .await
            .unwrap();
        assert_eq!(robots.text().await.unwrap(), "User-agent: *\nDisallow: /\n");

        // Like Beacon's host guard, only the Host header decides, never an absolute URI.
        for (target, host, loader) in [
            ("http://content.test/", "cairn.test", false),
            ("http://cairn.test/", "content.test", true),
        ] {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::TcpStream::connect(base.trim_start_matches("http://"))
                .await
                .unwrap();
            stream
                .write_all(
                    format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            assert_eq!(
                response.contains("cairn:deliverable-render"),
                loader,
                "{target} {host}"
            );
        }

        for host in ["content.test.", "content.test:443"] {
            let response = client
                .get(format!("{base}/"))
                .header("host", host)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200, "{host}");
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains("cairn:deliverable-render"),
                "{host}"
            );
        }

        let beacon = client
            .get(format!("{base}/"))
            .header("host", "cairn.test")
            .send()
            .await
            .unwrap();
        assert_eq!(beacon.text().await.unwrap(), "beacon");
    }

    #[tokio::test]
    async fn a_shared_conversation_has_its_own_loader() {
        let content =
            UserContent::new("https://cairnusercontent.com", "https://cairn.build", false).unwrap();
        assert_eq!(
            content.shared_origin(),
            "https://cairnusercontent.com/shared"
        );
        let url = serve(content).await;
        let response = client()
            .get(format!("{url}/shared/"))
            .header("host", "cairnusercontent.com")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let policy = response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .to_owned();
        // An opaque parent cannot be named; the page stays as isolated as Beacon's.
        assert!(!policy.contains("frame-ancestors"));
        assert!(policy.starts_with("sandbox allow-scripts allow-forms; default-src 'none'"));
        let page = response.text().await.unwrap();
        assert!(page.contains("const allowed = origin => origin === 'null'"));
        assert!(page.contains("parent === window ||"));
    }
}
