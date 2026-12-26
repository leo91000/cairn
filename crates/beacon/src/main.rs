use std::{
    env,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    routing::{any, get},
};
use cairn_beacon::html::escape_html;
use cairn_beacon::{
    AccountPushSender, BeaconConfig, EmailSender, FcmPushSender, OAuthProvider, OAuthProviders,
    PostHog, Relay, TrustedProxies, WebPushSender, router,
};
use reqwest::Client;
use serde_json::json;
use sqlx_postgres::PgPoolOptions;
use tower_http::{services::ServeDir, set_header::SetResponseHeaderLayer};
use url::Url;

struct HttpEmailSender {
    client: Client,
    endpoint: String,
    key: String,
    from: String,
    origin: String,
}

fn branded_email(origin: &str, body: &str) -> String {
    let logo = escape_html(&format!("{origin}/brand/cairn-wordmark.png"));
    format!(
        r#"<html><body style="background:#F4F2EC;color:#16151D;font-family:Arial,sans-serif"><div style="max-width:520px;margin:32px auto;padding:24px"><img src="{logo}" width="156" alt="Cairn" style="display:block;margin-bottom:32px">{body}</div></body></html>"#
    )
}

#[async_trait]
impl EmailSender for HttpEmailSender {
    async fn send_code(&self, email: &str, code: &str) -> Result<(), String> {
        let message = json!({
            "from": self.from,
            "to": [email],
            "subject": "Your Cairn sign-in code",
            "html": branded_email(&self.origin, &format!("<p>Your Cairn sign-in code is <strong>{}</strong>.</p><p>It expires in 10 minutes. If you did not request it, ignore this email.</p>", escape_html(code))),
            "text": format!("Your Cairn sign-in code is {code}. It expires in 10 minutes. If you did not request it, ignore this email."),
        });
        self.deliver(message).await
    }

    async fn send_invitation(
        &self,
        email: &str,
        installation: &str,
        url: &str,
    ) -> Result<(), String> {
        self.deliver(json!({
            "from": self.from,
            "to": [email],
            "subject": "Invitation to a Cairn installation",
            "html": branded_email(&self.origin, &format!("<p>You have been invited to the Cairn installation <strong>{}</strong>.</p><p><a href=\"{}\">Sign in or create your Cairn account</a> with this email address to accept.</p><p>Members use the owner’s coding-agent accounts and secrets. This invitation expires in 7 days.</p>", escape_html(installation), escape_html(url))),
            "text": format!("You have been invited to the Cairn installation \"{installation}\". Sign in or create your Cairn account with this email address to accept: {url}\nMembers use the owner's coding-agent accounts and secrets. This invitation expires in 7 days."),
        })).await
    }
}

impl HttpEmailSender {
    async fn deliver(&self, message: serde_json::Value) -> Result<(), String> {
        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.key)
            .json(&message)
            .send()
            .await
            .map_err(|_| "Email delivery failed".to_owned())?;

        if !response.status().is_success() {
            return Err("Email delivery failed".into());
        }

        Ok(())
    }
}

/// The node gateway built with this Beacon, which it serves to new nodes.
fn node_gateway(variable: &str, default: &str) -> Option<Vec<u8>> {
    let path = env::var(variable).unwrap_or_else(|_| default.to_owned());
    match std::fs::read(&path) {
        Ok(binary) => Some(binary),
        Err(_) => {
            tracing::warn!("No node gateway at {variable}; its nodes need a manager address");
            None
        }
    }
}

fn required(name: &str) -> Result<String, String> {
    env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("Set {name}"))
}

fn configured_oauth(name: &str, loopback: bool) -> Result<Option<OAuthProvider>, String> {
    let prefix = format!("CAIRN_BEACON_{name}");
    let client_id = env::var(format!("{prefix}_CLIENT_ID"))
        .ok()
        .filter(|value| !value.trim().is_empty());
    let client_secret = env::var(format!("{prefix}_CLIENT_SECRET"))
        .ok()
        .filter(|value| !value.trim().is_empty());
    let (client_id, client_secret) = match (client_id, client_secret) {
        (None, None) => return Ok(None),
        (Some(id), Some(secret)) => (id, secret),
        _ => {
            return Err(format!(
                "Set both {prefix}_CLIENT_ID and {prefix}_CLIENT_SECRET"
            ));
        }
    };

    let endpoint = |suffix: &str, default: &str| -> Result<String, String> {
        let key = format!("{prefix}_{suffix}");
        let value = env::var(&key).unwrap_or_else(|_| default.into());
        let url = Url::parse(&value).map_err(|_| format!("Invalid {key}"))?;
        let local_endpoint = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if !(url.scheme() == "https" || loopback && local_endpoint && url.scheme() == "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(format!(
                "{key} requires HTTPS (HTTP endpoints are only allowed on loopback in development)"
            ));
        }

        Ok(value)
    };

    let (authorization, token, userinfo, emails) = match name {
        "GOOGLE" => (
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://oauth2.googleapis.com/token",
            "https://openidconnect.googleapis.com/v1/userinfo",
            None,
        ),
        "GITHUB" => (
            "https://github.com/login/oauth/authorize",
            "https://github.com/login/oauth/access_token",
            "https://api.github.com/user",
            Some("https://api.github.com/user/emails"),
        ),
        _ => return Err("Unknown OAuth provider".into()),
    };

    Ok(Some(OAuthProvider {
        client_id,
        client_secret,
        authorization_url: endpoint("AUTHORIZATION_URL", authorization)?,
        token_url: endpoint("TOKEN_URL", token)?,
        userinfo_url: endpoint("USERINFO_URL", userinfo)?,
        emails_url: emails
            .map(|value| endpoint("EMAILS_URL", value))
            .transpose()?,
    }))
}

async fn run() -> Result<(), String> {
    let configured_origin = required("CAIRN_BEACON_ORIGIN")?;
    let origin_url = Url::parse(&configured_origin).map_err(|_| "Invalid CAIRN_BEACON_ORIGIN")?;
    let loopback = origin_url.host_str().is_some_and(|host| {
        matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.ends_with(".localhost")
    });
    if !(origin_url.scheme() == "https" || origin_url.scheme() == "http" && loopback)
        || origin_url.path() != "/"
        || origin_url.query().is_some()
        || origin_url.fragment().is_some()
        || !origin_url.username().is_empty()
        || origin_url.password().is_some()
    {
        return Err(
            "CAIRN_BEACON_ORIGIN must be an HTTPS origin (HTTP is allowed only on loopback)".into(),
        );
    }
    let origin = origin_url.origin().ascii_serialization();
    let subdomains = match env::var("CAIRN_BEACON_INSTALLATION_SUBDOMAINS").as_deref() {
        Ok("true") => true,
        Ok("false") | Err(_) => false,
        _ => return Err("CAIRN_BEACON_INSTALLATION_SUBDOMAINS must be true or false".into()),
    };
    let mut hosts = cairn_beacon::InstallationHosts::new(&origin, subdomains)?;
    let usercontent = match env::var("CAIRN_BEACON_USERCONTENT_ORIGIN") {
        Ok(value) if !value.is_empty() => {
            Some(cairn_beacon::UserContent::new(&value, &origin, subdomains)?)
        }
        _ => None,
    };

    let endpoint = env::var("CAIRN_BEACON_EMAIL_ENDPOINT")
        .unwrap_or_else(|_| "https://api.resend.com/emails".into());
    let email_url = Url::parse(&endpoint).map_err(|_| "Invalid CAIRN_BEACON_EMAIL_ENDPOINT")?;
    if email_url.scheme() != "https" && !(loopback && email_url.scheme() == "http") {
        return Err("CAIRN_BEACON_EMAIL_ENDPOINT requires HTTPS outside development".into());
    }

    if let Some(domain) = email_url.domain() {
        hosts.reserve_service_host(domain);
    }
    let from = required("CAIRN_BEACON_EMAIL_FROM")?;
    hosts.reserve_sender(&from);
    let sender = HttpEmailSender {
        client: Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "Could not configure email delivery")?,
        endpoint,
        key: required("CAIRN_BEACON_EMAIL_KEY")?,
        from,
        origin: origin.clone(),
    };

    let address: SocketAddr = env::var("CAIRN_BEACON_LISTEN")
        .unwrap_or_else(|_| "127.0.0.1:4311".into())
        .parse()
        .map_err(|_| "Invalid CAIRN_BEACON_LISTEN")?;

    let web = PathBuf::from(env::var("CAIRN_BEACON_WEB_DIR").unwrap_or_else(|_| "dist".into()));
    if !web.join("beacon.html").is_file() {
        return Err("Build the web application with pnpm build before starting Beacon".into());
    }

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&required("CAIRN_BEACON_DATABASE_URL")?)
        .await
        .map_err(|_| "Could not connect to the beacon Postgres database")?;

    let oauth = OAuthProviders {
        google: configured_oauth("GOOGLE", loopback)?,
        github: configured_oauth("GITHUB", loopback)?,
        android_certificates: env::var("CAIRN_BEACON_ANDROID_CERTIFICATES")
            .unwrap_or_default()
            .split(',')
            .filter(|value| !value.trim().is_empty())
            .map(|value| {
                let decoded = hex::decode(value.trim().replace(':', ""))
                    .map_err(|_| "Invalid Android signing certificate fingerprint")?;
                <[u8; 32]>::try_from(decoded)
                    .map_err(|_| "Android signing fingerprints require SHA-256")
            })
            .collect::<Result<Vec<_>, _>>()?,
        ..Default::default()
    };
    let proxies: TrustedProxies = env::var("CAIRN_BEACON_TRUSTED_PROXIES")
        .unwrap_or_default()
        .parse()
        .map_err(str::to_owned)?;
    let web_push = match (
        env::var("CAIRN_BEACON_VAPID_PRIVATE_KEY")
            .ok()
            .filter(|value| !value.is_empty()),
        env::var("CAIRN_BEACON_VAPID_SUBJECT")
            .ok()
            .filter(|value| !value.is_empty()),
    ) {
        (None, None) => None,
        (Some(private), Some(subject)) => {
            hosts.reserve_endpoint(&subject);
            Some(WebPushSender::new(&private, subject)?)
        }
        _ => {
            return Err(
                "Set both CAIRN_BEACON_VAPID_PRIVATE_KEY and CAIRN_BEACON_VAPID_SUBJECT".into(),
            );
        }
    };
    let fcm_json = env::var("CAIRN_BEACON_FCM_SERVICE_ACCOUNT_JSON")
        .ok()
        .filter(|value| !value.is_empty());
    let fcm_file = env::var("CAIRN_BEACON_FCM_SERVICE_ACCOUNT")
        .ok()
        .filter(|value| !value.is_empty());
    let android_push = match (fcm_json, fcm_file) {
        (None, None) => None,
        (Some(account), None) => Some(FcmPushSender::new(&account)?),
        (None, Some(path)) => {
            let account = std::fs::read_to_string(path)
                .map_err(|_| "Could not read FCM service account file")?;
            Some(FcmPushSender::new(&account)?)
        }
        (Some(_), Some(_)) => {
            return Err("Configure only one FCM service account source".into());
        }
    };
    let push: Option<Arc<dyn cairn_beacon::PushSender>> =
        if web_push.is_some() || android_push.is_some() {
            Some(Arc::new(AccountPushSender {
                web: web_push,
                android: android_push,
            }))
        } else {
            None
        };
    let mut relay = Relay::default();
    if let Ok(value) = env::var("CAIRN_BEACON_WEBHOOK_KEY")
        && !value.is_empty()
    {
        let mut key = [0; 32];
        hex::decode_to_slice(value, &mut key).map_err(|_| "Invalid CAIRN_BEACON_WEBHOOK_KEY")?;
        relay = relay.with_webhook_key(key);
    }
    let setting = |name| env::var(name).ok().filter(|value| !value.is_empty());
    match (
        setting("CAIRN_BEACON_LIVE_DOMAIN"),
        setting("CAIRN_BEACON_LIVE_ORIGIN"),
        setting("CAIRN_BEACON_LIVE_KEY"),
    ) {
        (None, None, None) => {}
        (Some(domain), Some(control), Some(key)) => {
            hosts.reserve_endpoint(&control);
            relay = relay.with_live(&origin_url, &domain, &control, key)?;
        }
        _ => return Err("Configure all three Beacon Live settings or leave them empty".into()),
    }
    relay.set_stun_url(
        env::var("CAIRN_BEACON_STUN_URL").unwrap_or(cairn_beacon::stun::url(&origin)?.to_owned()),
    )?;
    let stun_address = env::var("CAIRN_BEACON_STUN_LISTEN").unwrap_or_else(|_| {
        if loopback {
            "127.0.0.1:0".into()
        } else {
            "0.0.0.0:3478".into()
        }
    });
    hosts.reserve_endpoint(&format!("stun:{stun_address}"));
    let stun_socket = tokio::net::UdpSocket::bind(&stun_address)
        .await
        .map_err(|_| "Could not bind beacon STUN listener")?;
    let stun_status = cairn_beacon::stun::Status::default();
    let stun = tokio::spawn(cairn_beacon::stun::serve_with_status(
        stun_socket,
        stun_status.clone(),
    ));
    let health_pool = pool.clone();
    let readiness = Arc::new(AtomicBool::new(false));
    let health_readiness = readiness.clone();
    let posthog = PostHog::from_env(loopback)?;
    if let Some(host) = posthog.host() {
        hosts.reserve_endpoint(host);
    }

    let commit = env::var("APP_COMMIT").unwrap_or_else(|_| "development".into());
    let runtime_id = env::var("APP_RUNTIME_ID").unwrap_or_else(|_| commit.clone());
    let shell = hosts.shell(
        &tokio::fs::read_to_string(web.join("beacon.html"))
            .await
            .map_err(|_| "Could not read the Beacon browser shell")?,
        posthog.public_key(),
    );
    let shell = Arc::new(match &usercontent {
        Some(content) => content.shell(&shell),
        None => shell,
    });
    let shell_page = get(move || {
        let shell = shell.clone();
        async move {
            (
                [(header::CACHE_CONTROL, "no-store")],
                axum::response::Html(shell.as_str().to_owned()),
            )
        }
    });
    let mut app = router(BeaconConfig {
        pool: pool.clone(),
        sender: Arc::new(sender),
        hosts: hosts.clone(),
        oauth,
        relay: relay.clone(),
        trusted_proxies: proxies,
        push,
        posthog: posthog.clone(),
    })
    .await
    .map_err(|_| "Beacon database migration failed")?
    .0
    .merge(cairn_beacon::installer::release_router(
        env::var("CAIRN_INSTALLATION_IMAGE").ok(),
    )?)
    .merge(cairn_beacon::installer::gateway_router(
        &origin,
        cairn_beacon::installer::Gateways {
            linux: node_gateway(
                "CAIRN_NODE_GATEWAY",
                "/usr/local/lib/cairn/cairn-node-gateway",
            ),
            macos: node_gateway(
                "CAIRN_NODE_GATEWAY_MACOS",
                "/usr/local/lib/cairn/cairn-node-gateway-macos-arm64",
            ),
        },
    ))
    .merge(cairn_beacon::installer::windows_gateway_router(
        &origin,
        node_gateway(
            "CAIRN_NODE_GATEWAY_WINDOWS",
            "/usr/local/lib/cairn/cairn-node-gateway.exe",
        ),
    ))
    .route(
        "/health",
        get(move || {
            let ready = health_readiness.load(Ordering::Relaxed);
            let stun = stun_status.snapshot();
            let commit = commit.clone();
            let runtime_id = runtime_id.clone();
            async move {
                let status = if ready {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                };
                (
                    status,
                    [(header::CACHE_CONTROL, "no-store")],
                    Json(json!({
                        "status": if ready { "ok" } else { "unavailable" },
                        "commit": commit,
                        "runtimeId": runtime_id,
                        "stun": stun,
                    })),
                )
            }
        }),
    )
    .route("/api/{*path}", any(|| async { StatusCode::NOT_FOUND }))
    .route("/", shell_page.clone())
    .route("/index.html", shell_page.clone())
    .route("/beacon.html", shell_page.clone())
    .fallback_service(ServeDir::new(&web).fallback(shell_page))
    .layer(SetResponseHeaderLayer::if_not_present(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("frame-ancestors 'none'"),
    ))
    .layer(SetResponseHeaderLayer::if_not_present(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    ));

    // TLS terminates at the configured beacon origin's trusted proxy.
    if origin_url.scheme() == "https" {
        app = app.layer(SetResponseHeaderLayer::overriding(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        ));
    }

    app = cairn_beacon::observe_performance_uploads(hosts.layer(app, pool.clone()));

    // Outermost: the user content host never reaches Beacon routes or the host guard.
    if let Some(content) = usercontent {
        app = content.layer(app);
    }

    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|_| "Could not bind CAIRN_BEACON_LISTEN")?;

    // Public probes read this cache, never borrow a database connection.
    // Start unavailable and bound sampling even if the API pool is saturated.
    let readiness_probe = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            interval.tick().await;

            let sample = tokio::time::timeout(
                Duration::from_secs(1),
                sqlx_core::query::query("SELECT 1").execute(&health_pool),
            )
            .await;
            let ready = matches!(sample, Ok(Ok(_)));
            readiness.store(ready, Ordering::Relaxed);
        }
    });

    let webhook_pool = pool.clone();
    let webhook_maintenance = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if cairn_beacon::cleanup_provider_webhooks(&webhook_pool)
                .await
                .is_err()
            {
                tracing::warn!("Beacon webhook expiration cleanup failed");
            }
        }
    });

    let maintenance = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if cairn_beacon::cleanup_expired(&pool).await.is_err() {
                tracing::warn!("Beacon expiration cleanup failed; will retry next hour");
            }
        }
    });

    tracing::info!("Beacon listening");
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("Could not register shutdown signal");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        relay.shutdown();
    })
    .await
    .map_err(|_| "Beacon HTTP server stopped unexpectedly".to_owned());
    readiness_probe.abort();
    maintenance.abort();
    webhook_maintenance.abort();
    stun.abort();
    posthog.flush().await;
    result
}

#[tokio::main]
async fn main() {
    // The workspace compiles both rustls providers: choose one before any TLS client exists.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();
    if let Err(error) = run().await {
        // Configuration and transport errors above never include secrets or provider bodies.
        tracing::error!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::State, routing::post};
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn email_delivery_uses_configured_origin_escapes_html_and_preserves_text() {
        let (mailbox, mut messages) = mpsc::channel::<serde_json::Value>(2);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .route(
                        "/emails",
                        post(
                            |State(mailbox): State<mpsc::Sender<serde_json::Value>>,
                             Json(message): Json<serde_json::Value>| async move {
                                mailbox.send(message).await.unwrap();
                                StatusCode::OK
                            },
                        ),
                    )
                    .with_state(mailbox),
            )
            .await
            .unwrap();
        });
        let sender = HttpEmailSender {
            client: Client::new(),
            endpoint: format!("http://{address}/emails"),
            key: "fixture-only".into(),
            from: "cairn@example.test".into(),
            origin: "https://staging.example.test".into(),
        };
        sender
            .send_code("member@example.test", "<code>&\"'")
            .await
            .unwrap();
        let code = messages.recv().await.unwrap();
        let html = code["html"].as_str().unwrap();
        assert!(html.contains("https://staging.example.test/brand/cairn-wordmark.png"));
        assert!(html.contains("<strong>&lt;code&gt;&amp;&quot;&#39;</strong>"));
        assert_eq!(
            code["text"],
            "Your Cairn sign-in code is <code>&\"'. It expires in 10 minutes. If you did not request it, ignore this email."
        );

        let invitation_url = "https://staging.example.test/?invite=1&name=\"test\"";
        sender
            .send_invitation("member@example.test", "<Workshop>&\"'", invitation_url)
            .await
            .unwrap();
        let invitation = messages.recv().await.unwrap();
        let html = invitation["html"].as_str().unwrap();
        assert!(html.contains("https://staging.example.test/brand/cairn-wordmark.png"));
        assert!(html.contains("<strong>&lt;Workshop&gt;&amp;&quot;&#39;</strong>"));
        assert!(
            html.contains(
                "href=\"https://staging.example.test/?invite=1&amp;name=&quot;test&quot;\""
            )
        );
        assert_eq!(
            invitation["text"],
            format!(
                "You have been invited to the Cairn installation \"<Workshop>&\"'\". Sign in or create your Cairn account with this email address to accept: {invitation_url}\nMembers use the owner's coding-agent accounts and secrets. This invitation expires in 7 days."
            )
        );
        server.abort();
    }
}
