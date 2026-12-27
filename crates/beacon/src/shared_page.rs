//! The web app's page for a conversation link.
//!
//! It answers a browser opening the link; the page then reads the conversation as
//! data from the same address. Every other reader, and a browser without scripts,
//! still gets the installation's self-contained document.

use crate::UserContent;
use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{HeaderValue, Method, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};

#[derive(Clone)]
pub struct SharedPage {
    page: String,
    policy: HeaderValue,
}

impl SharedPage {
    /// `html` is the built page and `origin` the bare Beacon origin.
    pub fn new(
        html: &str,
        origin: &str,
        usercontent: Option<&UserContent>,
    ) -> Result<Self, String> {
        let frames = usercontent.map_or_else(
            || "'none'".into(),
            |content| format!("{}/", content.shared_origin()),
        );
        // `sandbox` without `allow-same-origin` keeps the page in an opaque origin: what
        // a stranger's conversation contains never meets the reader's Cairn session.
        // `allow-forms` lets the scripts of an HTML deliverable handle its forms, which a
        // frame cannot regain; `form-action` still blocks every submission.
        // Scripts come from the build alone, never from the files a link publishes.
        let policy = format!(
            "sandbox allow-scripts allow-forms allow-downloads allow-popups allow-popups-to-escape-sandbox; \
default-src 'none'; script-src {origin}/assets/ {origin}/pdfjs/ {origin}/theme.js 'wasm-unsafe-eval'; \
style-src {origin}/assets/ 'unsafe-inline'; font-src {origin}/assets/ {origin}/pdfjs/ data:; img-src {origin} https: data: blob:; \
media-src {origin} blob:; connect-src {origin}/api/public/ {origin}/assets/ {origin}/pdfjs/; \
worker-src {origin}/assets/ data:; frame-src {frames}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        );
        Ok(Self {
            page: usercontent.map_or_else(|| html.to_owned(), |content| content.shared_shell(html)),
            policy: HeaderValue::from_str(&policy)
                .map_err(|_| "Invalid Beacon origin for the shared page policy")?,
        })
    }

    pub fn layer(self, router: Router) -> Router {
        router.layer(middleware::from_fn(move |request: Request, next: Next| {
            let page = self.clone();
            async move {
                if opens_conversation(&request) {
                    return page.respond(request.method() == Method::HEAD);
                }
                let asset = ["/assets/", "/pdfjs/"]
                    .iter()
                    .any(|directory| request.uri().path().starts_with(directory));
                let opaque = request
                    .headers()
                    .get(header::ORIGIN)
                    .is_some_and(|origin| origin == "null");
                let mut response = next.run(request).await;
                if asset {
                    // An opaque origin loads module scripts and fonts across origins. No other
                    // may: a tab left on an installation's old address would follow the redirect
                    // and start a second copy of the app beside its own.
                    let headers = response.headers_mut();
                    headers.append(header::VARY, HeaderValue::from_static("origin"));
                    if opaque {
                        headers.insert(
                            header::ACCESS_CONTROL_ALLOW_ORIGIN,
                            HeaderValue::from_static("*"),
                        );
                    }
                }
                response
            }
        }))
    }

    fn respond(&self, head: bool) -> Response {
        let body = if head {
            Body::empty()
        } else {
            Body::from(self.page.clone())
        };
        let mut response = body.into_response();
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_SECURITY_POLICY, self.policy.clone());
        for (name, value) in [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::VARY, "sec-fetch-mode"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        headers.insert(
            "x-robots-tag",
            HeaderValue::from_static("noindex, nofollow, noarchive"),
        );
        response
    }
}

/// A browser navigating to a conversation link, without the parameters that select
/// data, an older page or the document for readers without scripts. Any other program,
/// even one that accepts HTML, gets the document it can read.
fn opens_conversation(request: &Request) -> bool {
    let conversation = matches!(
        request.uri().path().split('/').collect::<Vec<_>>().as_slice(),
        ["", "api", "public", "installations", installation, "conversations", token]
            if !installation.is_empty() && !token.is_empty()
    );
    conversation
        && matches!(*request.method(), Method::GET | Method::HEAD)
        && !request.uri().query().is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes()).any(|(name, _)| {
                matches!(&*name, "plain" | "data" | "before" | "message" | "offset")
            })
        })
        && request
            .headers()
            .get("sec-fetch-mode")
            .is_some_and(|mode| mode == "navigate")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use reqwest::StatusCode;

    const LINK: &str = "/api/public/installations/home/conversations/token";

    async fn serve(usercontent: Option<UserContent>) -> String {
        let page = SharedPage::new(
            "<div id=\"app\"></div>",
            "https://cairn.build",
            usercontent.as_ref(),
        )
        .unwrap();
        let router = page.layer(Router::new().fallback(get(|| async { "beacon" })));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{address}")
    }

    async fn read(url: String, mode: &str) -> reqwest::Response {
        reqwest::Client::new()
            .get(url)
            .header("accept", "text/html")
            .header("sec-fetch-mode", mode)
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_browser_opens_the_page_in_an_opaque_origin() {
        let usercontent =
            UserContent::new("https://content.example", "https://cairn.build", false).unwrap();
        let url = serve(Some(usercontent)).await;
        let response = read(format!("{url}{LINK}?utm_source=mail"), "navigate").await;
        assert_eq!(response.status(), StatusCode::OK);
        let policy = response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(policy.starts_with("sandbox allow-scripts "));
        assert!(!policy.contains("allow-same-origin"));
        assert!(policy.contains(" allow-forms ") && policy.contains("; form-action 'none';"));
        // A published file must never be a script of the page.
        let scripts = policy
            .split(';')
            .find(|directive| directive.trim().starts_with("script-src"))
            .unwrap();
        assert!(!scripts.contains("'self'") && !scripts.contains("unsafe-inline"));
        // The PDF reader's worker and the fonts it brings.
        assert!(policy.contains("worker-src https://cairn.build/assets/ data:;"));
        assert!(
            policy
                .contains("font-src https://cairn.build/assets/ https://cairn.build/pdfjs/ data:;")
        );
        assert!(policy.contains("frame-src https://content.example/shared/;"));
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        assert!(
            response.headers()["x-robots-tag"]
                .to_str()
                .unwrap()
                .contains("noindex")
        );
        assert!(
            response
                .text()
                .await
                .unwrap()
                .contains("data-usercontent-origin=\"https://content.example/shared\"")
        );
    }

    #[tokio::test]
    async fn other_readers_and_addresses_pass_through() {
        let url = serve(None).await;
        for (path, mode) in [
            (LINK.to_owned(), "cors"),
            (format!("{LINK}?data=1"), "navigate"),
            (format!("{LINK}?before=12"), "navigate"),
            (format!("{LINK}?plain=1"), "navigate"),
            (format!("{LINK}/artifacts/file"), "navigate"),
            (
                "/api/public/installations/home/artifacts/token".into(),
                "navigate",
            ),
        ] {
            let response = read(format!("{url}{path}"), mode).await;
            assert_eq!(response.text().await.unwrap(), "beacon", "{path} {mode}");
        }
    }

    #[tokio::test]
    async fn only_built_assets_are_readable_from_the_opaque_origin() {
        let url = serve(None).await;
        for (path, origin, readable) in [
            ("/assets/app.js", "null", true),
            ("/pdfjs/1/cmaps/a.bcmap", "null", true),
            // The old address of a renamed installation redirects here.
            ("/assets/app.js", "https://old.cairn.build", false),
            ("/", "null", false),
            ("/api/account/session", "null", false),
        ] {
            let response = reqwest::Client::new()
                .get(format!("{url}{path}"))
                .header("origin", origin)
                .send()
                .await
                .unwrap();
            let headers = response.headers();
            assert_eq!(
                headers.contains_key("access-control-allow-origin"),
                readable,
                "{path} {origin}"
            );
            // A copy kept by the browser serves only the kind of origin it was sent to.
            let varies = headers.get("vary").is_some_and(|vary| vary == "origin");
            assert_eq!(varies, path != "/" && !path.starts_with("/api/"), "{path}");
        }
    }
}
