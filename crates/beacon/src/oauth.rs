use super::*;
use axum::{
    extract::{Form, Path, Query},
    response::{Html, Redirect},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Serialize;
use std::time::Duration;
use url::Url;

#[derive(Clone)]
pub struct OAuthProvider {
    pub client_id: String,
    pub client_secret: String,
    pub authorization_url: String,
    pub token_url: String,
    pub userinfo_url: String,
    pub emails_url: Option<String>,
}

impl OAuthProvider {
    fn scope(&self) -> &'static str {
        if self.emails_url.is_some() {
            "user:email"
        } else {
            "openid email"
        }
    }

    async fn identity(
        &self,
        client: &reqwest::Client,
        access_token: &str,
    ) -> Result<VerifiedIdentity, ApiError> {
        let identity: Value = client
            .get(&self.userinfo_url)
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|_| unavailable())?
            .error_for_status()
            .map_err(|_| unavailable())?
            .json()
            .await
            .map_err(|_| unavailable())?;

        let (subject, email) = if self.emails_url.is_some() {
            let subject = identity["id"].as_u64().ok_or_else(rejected)?.to_string();
            let emails: Vec<Value> = client
                .get(self.emails_url.as_ref().ok_or_else(unavailable)?)
                .bearer_auth(access_token)
                .send()
                .await
                .map_err(|_| unavailable())?
                .error_for_status()
                .map_err(|_| unavailable())?
                .json()
                .await
                .map_err(|_| unavailable())?;
            let email = emails
                .iter()
                .find(|item| item["verified"] == true && item["primary"] == true)
                .and_then(|item| item["email"].as_str())
                .ok_or_else(rejected)?
                .to_owned();
            (subject, email)
        } else {
            if identity["email_verified"] != true {
                return Err(rejected());
            }
            let subject = identity["sub"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(rejected)?
                .to_owned();
            let email = identity["email"].as_str().ok_or_else(rejected)?.to_owned();
            (subject, email)
        };

        let email = normalized_email(&email).map_err(|_| rejected())?;
        Ok(VerifiedIdentity {
            subject,
            email,
            profile: identity,
            analytics_opt_out: false,
        })
    }

    async fn revoke_token(
        &self,
        client: &reqwest::Client,
        access_token: &str,
    ) -> Result<(), ApiError> {
        if self.emails_url.is_none() {
            return Ok(());
        }

        // GitHub's app-token endpoint shares the API prefix of /user, including
        // an overridden API prefix in loopback tests. Encode the client ID as a segment.
        let mut url = Url::parse(&self.userinfo_url).map_err(|_| unavailable())?;
        url.set_query(None);
        url.set_fragment(None);
        url.path_segments_mut()
            .map_err(|()| unavailable())?
            .pop_if_empty()
            .pop()
            .push("applications")
            .push(&self.client_id)
            .push("token");

        let response = client
            .delete(url)
            .basic_auth(&self.client_id, Some(&self.client_secret))
            .header(header::ACCEPT, "application/vnd.github+json")
            .json(&json!({ "access_token": access_token }))
            .send()
            .await
            .map_err(|_| unavailable())?;

        if response.status() != StatusCode::NO_CONTENT {
            return Err(unavailable());
        }

        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct OAuthProviders {
    pub google: Option<OAuthProvider>,
    pub github: Option<OAuthProvider>,
    /// Production defaults to Google’s fixed JWKS endpoint.
    pub google_jwks_url: Option<String>,
    pub android_certificates: Vec<[u8; 32]>,
}

impl OAuthProviders {
    fn provider(&self, name: &str) -> Result<&OAuthProvider, ApiError> {
        let configured = match name {
            "google" => &self.google,
            "github" => &self.github,
            _ => &None,
        };
        configured.as_ref().ok_or(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Sign-in provider unavailable",
        ))
    }
}

pub(super) async fn options(State(service): State<Service>) -> Json<Value> {
    let mut response = json!({
        "passkeys": passkeys::available(&service),
        "google": service.oauth.google.is_some(),
        "github": service.oauth.github.is_some(),
    });
    if let Some(posthog) = service.posthog.client_config()
        && let Some(object) = response.as_object_mut()
    {
        object.insert("posthog".into(), posthog);
    }
    Json(response)
}

#[derive(Serialize, Deserialize)]
struct OAuthState {
    verifier: String,
    #[serde(default)]
    native: bool,
    #[serde(default)]
    return_id: Option<String>,
    #[serde(default)]
    analytics_opt_out: bool,
}

pub(super) fn browser_cookie(service: &Service, name: &str, token: &str, max_age: u16) -> String {
    let secure = if service.origin.starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    format!("{name}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

const SHARED_BROWSER_COOKIE: &str = "cairn_oauth";

fn attempt_cookie(state: &str) -> String {
    format!("cairn_oauth_{state}")
}

pub(super) async fn start(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(name): Path<String>,
    headers: HeaderMap,
    input: Option<Json<OAuthStart>>,
) -> Result<Response, ApiError> {
    let provider = service.oauth.provider(&name)?;
    let Json(input) = input.unwrap_or_default();
    let native = input.native;
    let return_id = input.return_id.filter(|id| {
        !native && uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id)
    });
    if native && name == "google" {
        return google_start(&service, peer, &headers).await;
    }
    // A logged-in flow is explicit linking and must be protected like any mutation.
    let account_id = if session_token(&headers).is_empty() {
        None
    } else {
        Some(account::confirmed_session(&service, &headers).await?.0)
    };

    consume_limit(
        &service.pool,
        &format!("oauth:{}", super::network::rate_limit_address(peer.ip())),
        30,
    )
    .await?;

    let state = random_token();
    let browser = random_token();
    let verifier = random_token();
    let mut url = Url::parse(&provider.authorization_url).map_err(|_| unavailable())?;
    let redirect_uri = format!("{}/api/account/oauth/{name}/callback", service.origin);
    url.query_pairs_mut()
        .append_pair("client_id", &provider.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", provider.scope())
        .append_pair("state", &state)
        .append_pair("code_challenge_method", "S256")
        .append_pair(
            "code_challenge",
            &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
        );

    let mut transaction = service.pool.begin().await?;
    if let Some(account) = &account_id {
        lock_and_confirm_linking_session(&mut transaction, &headers, account).await?;
    }

    let analytics_opt_out = !crate::posthog::analytics_allowed(&headers);
    query("INSERT INTO sign_in_challenges (id, kind, browser_digest, account_id, session_digest, state) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(&state).bind(format!("oauth:{name}")).bind(digest(&browser)).bind(&account_id)
        .bind(digest(session_token(&headers)))
        .bind(serde_json::to_string(&OAuthState { verifier, native, return_id, analytics_opt_out }).map_err(|_| unavailable())?)
        .execute(&mut *transaction).await?;

    if native {
        let secret = random_token();
        let launcher = random_token();
        query("INSERT INTO native_oauth_handovers (id, provider, secret_digest, launcher_digest, browser_token, authorization_url, link_account, session_digest) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(&state).bind(&name).bind(digest(&secret)).bind(digest(&launcher)).bind(&browser)
            .bind(url.as_str()).bind(&account_id).bind(digest(session_token(&headers)))
            .execute(&mut *transaction).await?;
        transaction.commit().await?;

        let mut launch = Url::parse(&format!(
            "{}/api/account/oauth/{name}/native/browser",
            service.origin
        ))
        .map_err(|_| unavailable())?;
        launch
            .query_pairs_mut()
            .append_pair("challenge", &state)
            .append_pair("token", &launcher);
        return Ok(Json(json!({
            "url": launch.as_str(),
            "challenge": state,
            "secret": secret,
        }))
        .into_response());
    }

    transaction.commit().await?;

    Ok((
        [(
            header::SET_COOKIE,
            browser_cookie(&service, &attempt_cookie(&state), &browser, 300),
        )],
        Json(json!({ "url": url.as_str() })),
    )
        .into_response())
}

#[derive(Deserialize)]
pub(super) struct Callback {
    state: String,
    code: Option<String>,
}

fn unavailable() -> ApiError {
    ApiError::Http(
        StatusCode::SERVICE_UNAVAILABLE,
        "Sign-in provider unavailable. Please try again.",
    )
}

fn rejected() -> ApiError {
    ApiError::Http(
        StatusCode::UNAUTHORIZED,
        "Unable to verify this sign-in. Please try again.",
    )
}

fn browser_return(return_id: Option<&str>, error: Option<&str>) -> String {
    let mut url = url::form_urlencoded::Serializer::new(String::new());
    if let Some(id) = return_id {
        url.append_pair("cairn_oauth_return", id);
    }
    if let Some(error) = error {
        url.append_pair("sign_in_error", error);
    }

    let query = url.finish();
    if query.is_empty() {
        "/".to_owned()
    } else {
        format!("/?{query}")
    }
}

pub(super) async fn callback(
    State(service): State<Service>,
    Path(name): Path<String>,
    headers: HeaderMap,
    query: Result<Query<Callback>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let mut cookie = SHARED_BROWSER_COOKIE.to_owned();
    let mut return_id = None;
    let result = async {
        let Query(input) = query.map_err(|_| rejected())?;
        if input.state.len() != 64 || !input.state.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(rejected());
        }

        cookie = attempt_cookie(&input.state);
        let attempt_token = cookie_token(&headers, &cookie);
        let uses_shared_cookie = attempt_token.is_empty();
        let token = if uses_shared_cookie { cookie_token(&headers, SHARED_BROWSER_COOKIE) } else { attempt_token };
        let row: Option<(Option<String>, String, String)> = query_as("DELETE FROM sign_in_challenges WHERE id = $1 AND kind = $2 AND browser_digest = $3 AND expires_at > now() RETURNING account_id, session_digest, state")
            .bind(&input.state).bind(format!("oauth:{name}")).bind(digest(token))
            .fetch_optional(&service.pool).await?;

        let (link_account, session_digest, state) = row.ok_or_else(rejected)?;
        if uses_shared_cookie {
            cookie = SHARED_BROWSER_COOKIE.to_owned();
        }


        let state: OAuthState = serde_json::from_str(&state).map_err(|_| rejected())?;
        return_id.clone_from(&state.return_id);
        let challenge = BrowserChallenge { account: link_account, session_digest, state };
        complete_callback(&service, &name, &headers, input, challenge).await
    }.await;

    let return_id = return_id.as_deref();
    let error_redirect =
        |error| Redirect::to(&browser_return(return_id, Some(error))).into_response();
    let mut response = result.unwrap_or_else(|error| match error {
        ApiError::Http(StatusCode::CONFLICT, _) => error_redirect("oauth_link_required"),
        ApiError::Http(StatusCode::FORBIDDEN, _) => error_redirect("oauth_proof"),
        ApiError::Http(StatusCode::SERVICE_UNAVAILABLE, _) => {
            let retry =
                crate::html::escape_html(&browser_return(return_id, Some("oauth_unavailable")));
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONTENT_SECURITY_POLICY, SIGNAL_HTML_CSP)],
                Html(signal_oauth_html(
                    "en",
                    "Sign-in provider unavailable",
                    &format!(
                        "<div class='badge warn' aria-hidden='true'>!</div>\
                         <h1>Sign-in provider unavailable</h1>\
                         <p class='lead'>Please try again or use another sign-in method.</p>\
                         <a class='btn primary' href='{retry}'>Try again</a>"
                    ),
                )),
            )
                .into_response()
        }
        _ => error_redirect("oauth"),
    });
    response.headers_mut().append(
        header::SET_COOKIE,
        browser_cookie(&service, &cookie, "", 0)
            .parse()
            .expect("validated attempt cookie"),
    );
    response
        .headers_mut()
        .entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("no-referrer"));
    response
}

struct BrowserChallenge {
    account: Option<String>,
    session_digest: String,
    state: OAuthState,
}

async fn complete_callback(
    service: &Service,
    name: &str,
    headers: &HeaderMap,
    input: Callback,
    challenge: BrowserChallenge,
) -> Result<Response, ApiError> {
    let provider = service.oauth.provider(name)?;
    let BrowserChallenge {
        account: link_account,
        session_digest,
        state,
    } = challenge;
    if link_account.is_some() {
        if state.native {
            let mut connection = service.pool.acquire().await?;
            confirmed_native_link(
                &mut connection,
                link_account.as_deref().ok_or_else(rejected)?,
                &session_digest,
            )
            .await?;
        } else {
            let account = methods::authenticated(service, headers, false).await?;
            if link_account.as_deref() != Some(&account.0)
                || session_digest != digest(session_token(headers))
            {
                return Err(rejected());
            }
            let mut connection = service.pool.acquire().await?;
            account::require_recent_proof(&mut connection, headers).await?;
        }
    }

    let code = input.code.ok_or_else(rejected)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Cairn account sign-in")
        .build()
        .map_err(|_| unavailable())?;

    let token: Value = client
        .post(&provider.token_url)
        .header(header::ACCEPT, "application/json")
        .form(&[
            ("client_id", provider.client_id.as_str()),
            ("client_secret", provider.client_secret.as_str()),
            ("code", code.as_str()),
            ("grant_type", "authorization_code"),
            (
                "redirect_uri",
                &format!("{}/api/account/oauth/{name}/callback", service.origin),
            ),
            ("code_verifier", &state.verifier),
        ])
        .send()
        .await
        .map_err(|_| unavailable())?
        .error_for_status()
        .map_err(|_| unavailable())?
        .json()
        .await
        .map_err(|_| unavailable())?;

    let access_token = token["access_token"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(rejected)?;
    let identity = provider.identity(&client, access_token).await;
    // Attempt cleanup even if identity verification failed. Never create a Cairn
    // session when GitHub refuses to revoke the identification token.
    provider.revoke_token(&client, access_token).await?;

    let mut identity = identity?;
    identity.analytics_opt_out = state.analytics_opt_out;

    if state.native {
        return native_confirmation(service, name, &input.state, identity).await;
    }
    let session_response =
        complete_identity(service, name, headers, identity, link_account, None, false).await?;

    // Provider tokens are deliberately discarded: GitHub identification grants no agent access.
    let mut response =
        Redirect::to(&browser_return(state.return_id.as_deref(), None)).into_response();
    for cookie in session_response.headers().get_all(header::SET_COOKIE) {
        response
            .headers_mut()
            .append(header::SET_COOKIE, cookie.clone());
    }

    Ok(response)
}

#[derive(Serialize, Deserialize)]
struct VerifiedIdentity {
    subject: String,
    email: String,
    profile: Value,
    #[serde(default)]
    analytics_opt_out: bool,
}

// The browser which proved the GitHub identity must explicitly authorize the
// Android handover. Possession of a launcher URL and polling secret is not consent.
async fn native_confirmation(
    service: &Service,
    name: &str,
    challenge: &str,
    mut identity: VerifiedIdentity,
) -> Result<Response, ApiError> {
    identity.email = normalized_email(&identity.email).map_err(|_| rejected())?;
    let displayed_email = crate::html::escape_html(&identity.email);

    // GitHub's public profile is unnecessary for its verified-email policy.
    identity.profile = Value::Null;
    let proof = random_token();
    let browser = random_token();
    let updated = query("UPDATE native_oauth_handovers SET pending_identity = $3, confirmation_digest = $4, confirmation_browser_digest = $5 WHERE id = $1 AND provider = $2 AND expires_at > clock_timestamp()")
        .bind(challenge).bind(name)
        .bind(serde_json::to_string(&identity).map_err(|_| unavailable())?)
        .bind(digest(&proof)).bind(digest(&browser)).execute(&service.pool).await?;
    if updated.rows_affected() != 1 {
        return Err(rejected());
    }
    let body = format!(
        "<div class='bridge' aria-hidden='true'>\
         <span class='tile gh'><svg viewBox='0 0 24 24' width='20' height='20' fill='currentColor'><path d='M12 .5C5.65.5.5 5.65.5 12c0 5.08 3.29 9.39 7.86 10.91.58.11.79-.25.79-.56 0-.27-.01-1.17-.02-2.12-3.2.7-3.88-1.36-3.88-1.36-.52-1.33-1.28-1.69-1.28-1.69-1.05-.72.08-.7.08-.7 1.16.08 1.77 1.19 1.77 1.19 1.03 1.76 2.7 1.25 3.36.96.1-.75.4-1.25.73-1.54-2.55-.29-5.24-1.28-5.24-5.68 0-1.25.45-2.28 1.19-3.08-.12-.29-.52-1.46.11-3.04 0 0 .97-.31 3.17 1.18a10.97 10.97 0 0 1 5.78 0c2.2-1.49 3.17-1.18 3.17-1.18.63 1.58.23 2.75.11 3.04.74.8 1.19 1.83 1.19 3.08 0 4.41-2.69 5.39-5.25 5.67.41.36.78 1.06.78 2.14 0 1.55-.01 2.8-.01 3.18 0 .31.21.68.8.56A11.51 11.51 0 0 0 23.5 12C23.5 5.65 18.35.5 12 .5z'/></svg></span>\
         <span class='arrow'>&rarr;</span>\
         <span class='tile cairn'>{CAIRN_SYMBOL_SVG}</span>\
         </div>\
         <h1>Autoriser l’application Cairn pour Android</h1>\
         <p class='lead'>Compte GitHub vérifié</p>\
         <p class='chip'><strong>{displayed_email}</strong></p>\
         <p class='note'>Cette autorisation connectera ou liera ce compte à l’application Cairn pour Android qui a demandé la connexion.</p>\
         <p class='alert' role=alert>Ne confirmez pas un lien reçu d’une autre personne. Continuez uniquement si vous venez de demander cette connexion dans Cairn sur votre appareil.</p>\
         <form method=post action='/api/account/oauth/github/native/confirm'>\
         <input type=hidden name=challenge value='{challenge}'>\
         <input type=hidden name=proof value='{proof}'>\
         <button class='btn primary' type=submit>Autoriser sur cet appareil</button></form>\
         <p class='foot'>Pour annuler, fermez cet onglet sans autoriser.</p>"
    );
    let html = signal_oauth_html("fr", "Autoriser Cairn pour Android", &body);
    Ok((
        [
            (
                header::SET_COOKIE,
                browser_cookie(service, "cairn_native_confirmation", &browser, 300),
            ),
            (header::CONTENT_SECURITY_POLICY, SIGNAL_HTML_CSP.into()),
            // Browser form POSTs need a non-null Origin for the exact-origin
            // check. Send only the public origin, never the callback's query.
            (header::REFERRER_POLICY, "strict-origin".into()),
        ],
        axum::response::Html(html),
    )
        .into_response())
}

#[derive(Deserialize)]
pub(super) struct NativeConfirmation {
    challenge: String,
    proof: String,
}

pub(super) async fn native_confirm(
    State(service): State<Service>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Form(input): Form<NativeConfirmation>,
) -> Result<Response, ApiError> {
    // The proof is in the page only; its independent HttpOnly cookie binds it
    // to the browser that authenticated. Origin checking is provided by the router.
    let row: Option<(String, Option<String>)> = query_as("UPDATE native_oauth_handovers SET confirmation_digest = NULL, confirmation_browser_digest = NULL WHERE id = $1 AND provider = $2 AND confirmation_digest = $3 AND confirmation_browser_digest = $4 AND pending_identity IS NOT NULL AND expires_at > clock_timestamp() RETURNING pending_identity, link_account")
        .bind(&input.challenge).bind(&name).bind(digest(&input.proof))
        .bind(digest(cookie_token(&headers, "cairn_native_confirmation")))
        .fetch_optional(&service.pool).await?;
    let (identity, link_account) = row.ok_or_else(rejected)?;
    let identity = serde_json::from_str(&identity).map_err(|_| rejected())?;
    let mut response = complete_identity(
        &service,
        &name,
        &headers,
        identity,
        link_account,
        Some(&input.challenge),
        true,
    )
    .await?;
    response.headers_mut().insert(
        header::SET_COOKIE,
        browser_cookie(&service, "cairn_native_confirmation", "", 0)
            .parse()
            .map_err(|_| unavailable())?,
    );
    Ok(response)
}

// The native browser has an independent cookie. Linking must still confirm the
// exact app session recorded when the handover started.
async fn confirmed_native_link(
    connection: &mut sqlx_postgres::PgConnection,
    account_id: &str,
    session_digest: &str,
) -> Result<(), ApiError> {
    let (active,): (bool,) = query_as("SELECT EXISTS (SELECT 1 FROM web_sessions WHERE digest = $1 AND account_id = $2 AND expires_at > clock_timestamp())")
        .bind(session_digest).bind(account_id).fetch_one(&mut *connection).await?;
    if !active {
        return Err(rejected());
    }

    account::require_recent_proof_for_session(connection, session_digest).await
}

// Both transports apply exactly the same verified-email and removed-method policy.
async fn complete_identity(
    service: &Service,
    name: &str,
    headers: &HeaderMap,
    identity: VerifiedIdentity,
    link_account: Option<String>,
    native: Option<&str>,
    native_client: bool,
) -> Result<Response, ApiError> {
    let VerifiedIdentity {
        subject,
        email,
        profile,
        analytics_opt_out,
    } = identity;
    let email = normalized_email(&email).map_err(|_| rejected())?;
    let domain = email
        .rsplit_once('@')
        .map(|(_, domain)| domain)
        .ok_or_else(rejected)?;
    let authoritative = name == "google"
        && (domain == "gmail.com"
            || profile["hd"]
                .as_str()
                .is_some_and(|hosted| hosted.to_lowercase() == domain));

    let mut transaction = service.pool.begin().await?;
    // A linked subject is the identity; a provider's mutable email is only used
    // to attach a new identity. Never move a method to another account.
    let linked_account: Option<(String,)> =
        query_as("SELECT account_id FROM sign_in_methods WHERE kind = $1 AND subject = $2")
            .bind(name)
            .bind(&subject)
            .fetch_optional(&mut *transaction)
            .await?;
    let (account_id, email, new_account) = if let Some((id,)) = linked_account {
        let (account_id, account_email): (String, String) =
            query_as("SELECT id, email FROM cairn_accounts WHERE id = $1 FOR NO KEY UPDATE")
                .bind(id)
                .fetch_optional(&mut *transaction)
                .await?
                .ok_or_else(rejected)?;
        (account_id, account_email, false)
    } else {
        let created: Option<(String,)> = query_as("INSERT INTO cairn_accounts (id, email) VALUES ($1, $2) ON CONFLICT (email) DO NOTHING RETURNING id")
            .bind(uuid::Uuid::new_v4().to_string()).bind(&email).fetch_optional(&mut *transaction).await?;
        if let Some((id,)) = created {
            (id, email, true)
        } else {
            let (id,): (String,) =
                query_as("SELECT id FROM cairn_accounts WHERE email = $1 FOR NO KEY UPDATE")
                    .bind(&email)
                    .fetch_one(&mut *transaction)
                    .await?;
            (id, email, false)
        }
    };

    if link_account.as_ref().is_some_and(|id| id != &account_id) {
        return Err(rejected());
    }

    if let Some(linked_account) = link_account.as_ref() {
        if let Some(handover) = native {
            let session: Option<(String,)> = query_as("SELECT session_digest FROM native_oauth_handovers WHERE id = $1 AND link_account = $2 AND expires_at > clock_timestamp()")
                .bind(handover).bind(linked_account).fetch_optional(&mut *transaction).await?;
            let (session_digest,) = session.ok_or_else(rejected)?;
            confirmed_native_link(&mut transaction, linked_account, &session_digest).await?;
        } else if methods::authenticated_on(&mut transaction, headers, false)
            .await?
            .0
            != *linked_account
        {
            return Err(rejected());
        }
        if native.is_none() {
            account::require_recent_proof(&mut transaction, headers).await?;
        }
    }

    // Re-read after serialization: another sign-in or removal may have finished.
    let existing: Option<(String, bool)> = query_as(
        "SELECT account_id, removed FROM sign_in_methods WHERE kind = $1 AND subject = $2",
    )
    .bind(name)
    .bind(&subject)
    .fetch_optional(&mut *transaction)
    .await?;
    if !new_account && existing.is_none() && link_account.is_none() && !authoritative {
        return Err(ApiError::Http(
            StatusCode::CONFLICT,
            "Sign in by email, then link this provider from Sign-in methods",
        ));
    }
    if existing.is_some_and(|(id, removed)| id != account_id || removed && link_account.is_none()) {
        return Err(rejected());
    }

    let linked = query("INSERT INTO sign_in_methods (id, account_id, kind, subject, label) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (kind, subject) DO UPDATE SET removed = false WHERE sign_in_methods.account_id = EXCLUDED.account_id AND (NOT sign_in_methods.removed OR $6)")
        .bind(uuid::Uuid::new_v4().to_string()).bind(&account_id).bind(name).bind(&subject).bind(&email)
        .bind(link_account.is_some()).execute(&mut *transaction).await?;
    if linked.rows_affected() != 1 {
        return Err(rejected());
    }

    if let Some(id) = native {
        let updated = query("UPDATE native_oauth_handovers SET ready_account = $2, method_subject = $3, pending_identity = NULL WHERE id = $1 AND provider = $4 AND expires_at > clock_timestamp()")
            .bind(id).bind(&account_id).bind(&subject).bind(name).execute(&mut *transaction).await?;
        if updated.rows_affected() != 1 {
            return Err(rejected());
        }
        transaction.commit().await?;
        if new_account && !analytics_opt_out {
            service.posthog.capture(
                headers,
                &account_id,
                "account_created",
                json!({ "method": name, "native": true }),
            );
        }
        let html = signal_oauth_html(
            "fr",
            "Cairn",
            "<div class='badge ok' aria-hidden='true'>\
             <svg viewBox='0 0 24 24' width='24' height='24' fill='none' stroke='currentColor' stroke-width='2.4' stroke-linecap='round' stroke-linejoin='round'><polyline points='20 6 9 17 4 12'/></svg>\
             </div>\
             <h1>Connexion réussie</h1>\
             <p class='lead'>Connexion réussie. Revenez dans l’application Cairn.</p>\
             <p class='foot'>Vous pouvez fermer cet onglet.</p>",
        );
        return Ok((
            [(header::CONTENT_SECURITY_POLICY, SIGNAL_HTML_CSP)],
            axum::response::Html(html),
        )
            .into_response());
    }

    let session_response = create_session(
        service,
        &mut transaction,
        &account_id,
        &email,
        headers,
        SessionProof::OAuth,
    )
    .await?;
    transaction.commit().await?;

    if !analytics_opt_out {
        service
            .posthog
            .identify(headers, &account_id, &email, json!({}));
        if new_account {
            service.posthog.capture(
                headers,
                &account_id,
                "account_created",
                json!({ "method": name, "native": native_client }),
            );
        }
        if link_account.is_none() {
            service.posthog.capture(
                headers,
                &account_id,
                "account_signed_in",
                json!({ "method": name, "native": native_client }),
            );
        }
    }

    Ok(session_response)
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OAuthStart {
    #[serde(default)]
    native: bool,
    return_id: Option<String>,
}

async fn lock_and_confirm_linking_session(
    connection: &mut sqlx_postgres::PgConnection,
    headers: &HeaderMap,
    account_id: &str,
) -> Result<(), ApiError> {
    query("SELECT id FROM cairn_accounts WHERE id = $1 FOR NO KEY UPDATE")
        .bind(account_id)
        .execute(&mut *connection)
        .await?;
    account::confirmed_session_on(connection, headers).await?;

    Ok(())
}

async fn google_start(
    service: &Service,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let provider = service.oauth.provider("google")?;
    let account = if session_token(headers).is_empty() {
        None
    } else {
        Some(account::confirmed_session(service, headers).await?.0)
    };
    consume_limit(
        &service.pool,
        &format!("oauth:{}", super::network::rate_limit_address(peer.ip())),
        30,
    )
    .await?;

    let challenge = random_token();
    let browser = random_token();
    let nonce = random_token();
    let mut transaction = service.pool.begin().await?;
    if let Some(account_id) = &account {
        lock_and_confirm_linking_session(&mut transaction, headers, account_id).await?;
    }

    query("INSERT INTO sign_in_challenges (id, kind, browser_digest, account_id, session_digest, state) VALUES ($1, 'google-native', $2, $3, $4, $5)")
        .bind(&challenge).bind(digest(&browser)).bind(account).bind(digest(session_token(headers))).bind(&nonce)
        .execute(&mut *transaction).await?;
    transaction.commit().await?;

    Ok((
        [(
            header::SET_COOKIE,
            browser_cookie(service, SHARED_BROWSER_COOKIE, &browser, 300),
        )],
        Json(json!({
            "challenge": challenge,
            "nonce": nonce,
            "clientId": provider.client_id,
        })),
    )
        .into_response())
}

#[derive(Deserialize)]
pub(super) struct GoogleCredential {
    challenge: String,
    credential: String,
}

pub(super) async fn google_credential(
    State(service): State<Service>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(input): Json<GoogleCredential>,
) -> Result<Response, ApiError> {
    use jwt_simple::prelude::*;
    if name != "google" || input.credential.len() > 16_384 {
        return Err(rejected());
    }
    let provider = service.oauth.provider("google")?;
    let row: Option<(Option<String>, String, String)> = query_as("DELETE FROM sign_in_challenges WHERE id = $1 AND kind = 'google-native' AND browser_digest = $2 AND expires_at > now() RETURNING account_id, session_digest, state")
        .bind(&input.challenge).bind(digest(cookie_token(&headers, SHARED_BROWSER_COOKIE))).fetch_optional(&service.pool).await?;
    let (link_account, session, nonce) = row.ok_or_else(rejected)?;
    if let Some(account) = link_account.as_ref() {
        let confirmed = account::confirmed_session(&service, &headers).await?;
        if confirmed.0 != *account || session != digest(session_token(&headers)) {
            return Err(rejected());
        }
    }

    let metadata = Token::decode_metadata(&input.credential).map_err(|_| rejected())?;
    let kid = metadata.key_id().ok_or_else(rejected)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| unavailable())?;
    let keys: Value = client
        .get(
            service
                .oauth
                .google_jwks_url
                .as_deref()
                .unwrap_or("https://www.googleapis.com/oauth2/v3/certs"),
        )
        .send()
        .await
        .map_err(|_| unavailable())?
        .error_for_status()
        .map_err(|_| unavailable())?
        .json()
        .await
        .map_err(|_| unavailable())?;
    let key = keys["keys"]
        .as_array()
        .and_then(|keys| {
            keys.iter()
                .find(|key| key["kid"] == kid && key["kty"] == "RSA" && key["alg"] == "RS256")
        })
        .ok_or_else(rejected)?;
    let n = URL_SAFE_NO_PAD
        .decode(key["n"].as_str().ok_or_else(rejected)?)
        .map_err(|_| rejected())?;
    let e = URL_SAFE_NO_PAD
        .decode(key["e"].as_str().ok_or_else(rejected)?)
        .map_err(|_| rejected())?;
    let claims = RS256PublicKey::from_components(&n, &e)
        .map_err(|_| rejected())?
        .verify_token::<Value>(
            &input.credential,
            Some(VerificationOptions {
                allowed_issuers: Some(HashSet::from_strings(&[
                    "https://accounts.google.com",
                    "accounts.google.com",
                ])),
                allowed_audiences: Some(HashSet::from_strings(&[&provider.client_id])),
                required_nonce: Some(nonce),
                time_tolerance: Some(jwt_simple::prelude::Duration::from_secs(30)),
                ..Default::default()
            }),
        )
        .map_err(|_| rejected())?;
    if claims.expires_at.is_none()
        || claims.issued_at.is_none()
        || claims.custom["email_verified"] != true
    {
        return Err(rejected());
    }
    let subject = claims
        .subject
        .filter(|value| !value.is_empty())
        .ok_or_else(rejected)?;
    let email = claims.custom["email"]
        .as_str()
        .ok_or_else(rejected)?
        .to_owned();
    complete_identity(
        &service,
        "google",
        &headers,
        VerifiedIdentity {
            subject,
            email,
            profile: claims.custom,
            analytics_opt_out: false,
        },
        link_account,
        None,
        true,
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct NativeLaunch {
    challenge: String,
    token: String,
}

pub(super) async fn native_browser(
    State(service): State<Service>,
    Path(name): Path<String>,
    Query(input): Query<NativeLaunch>,
) -> Result<Response, ApiError> {
    let mut transaction = service.pool.begin().await?;
    let row: Option<(String, String)> = query_as("SELECT browser_token, authorization_url FROM native_oauth_handovers WHERE id = $1 AND provider = $2 AND launcher_digest = $3 AND expires_at > now() FOR UPDATE")
        .bind(&input.challenge).bind(name).bind(digest(&input.token)).fetch_optional(&mut *transaction).await?;
    let (browser, authorization) = row.ok_or_else(rejected)?;
    query("UPDATE native_oauth_handovers SET launcher_digest = NULL, browser_token = NULL WHERE id = $1")
        .bind(&input.challenge).execute(&mut *transaction).await?;
    transaction.commit().await?;
    let mut response = Redirect::to(&authorization).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        browser_cookie(&service, SHARED_BROWSER_COOKIE, &browser, 300)
            .parse()
            .map_err(|_| unavailable())?,
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[derive(Deserialize)]
pub(super) struct NativeFinish {
    challenge: String,
    secret: String,
}

struct NativeHandover {
    link_account: Option<String>,
    session_digest: String,
    ready_account: Option<String>,
    method_subject: Option<String>,
}

impl<'r> sqlx_core::from_row::FromRow<'r, sqlx_postgres::PgRow> for NativeHandover {
    fn from_row(row: &'r sqlx_postgres::PgRow) -> Result<Self, sqlx_core::error::Error> {
        use sqlx_core::row::Row;
        Ok(Self {
            link_account: row.try_get("link_account")?,
            session_digest: row.try_get("session_digest")?,
            ready_account: row.try_get("ready_account")?,
            method_subject: row.try_get("method_subject")?,
        })
    }
}

pub(super) async fn native_finish(
    State(service): State<Service>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(input): Json<NativeFinish>,
) -> Result<Response, ApiError> {
    let mut transaction = service.pool.begin().await?;
    let row: Option<NativeHandover> = query_as("SELECT link_account, session_digest, ready_account, method_subject FROM native_oauth_handovers WHERE id = $1 AND provider = $2 AND secret_digest = $3 AND expires_at > clock_timestamp() FOR UPDATE")
        .bind(&input.challenge).bind(&name).bind(digest(&input.secret)).fetch_optional(&mut *transaction).await?;
    let NativeHandover {
        link_account: link,
        session_digest: session,
        ready_account: account,
        method_subject: subject,
    } = row.ok_or_else(rejected)?;
    if let Some(id) = link.as_ref()
        && (session != digest(session_token(&headers))
            || account::confirmed_session_on(&mut transaction, &headers)
                .await?
                .0
                != *id)
    {
        return Err(rejected());
    }
    let Some(account) = account else {
        return Ok((StatusCode::ACCEPTED, Json(json!({"pending": true}))).into_response());
    };
    let (email,): (String,) =
        query_as("SELECT email FROM cairn_accounts WHERE id = $1 FOR NO KEY UPDATE")
            .bind(&account)
            .fetch_one(&mut *transaction)
            .await?;
    if let Some(id) = link.as_ref()
        && account::confirmed_session_on(&mut transaction, &headers)
            .await?
            .0
            != *id
    {
        return Err(rejected());
    }
    let method: Option<(String,)> = query_as("SELECT id FROM sign_in_methods WHERE account_id = $1 AND kind = $2 AND subject = $3 AND NOT removed AND EXISTS(SELECT 1 FROM native_oauth_handovers h WHERE h.id = $4 AND h.expires_at > clock_timestamp())")
        .bind(&account).bind(&name).bind(subject).bind(&input.challenge).fetch_optional(&mut *transaction).await?;
    if method.is_none() {
        return Err(rejected());
    }

    // Keep the verified account/subject until the original expiry so a lost
    // response can be retried with the same secret. Every retry rechecks the
    // method and (for linking) the original session before issuing a fresh one.
    let response = create_session(
        &service,
        &mut transaction,
        &account,
        &email,
        &headers,
        SessionProof::OAuth,
    )
    .await?;
    transaction.commit().await?;

    service
        .posthog
        .identify(&headers, &account, &email, json!({}));
    if link.is_none() {
        service.posthog.capture(
            &headers,
            &account,
            "account_signed_in",
            json!({ "method": name, "native": true }),
        );
    }
    Ok(response)
}

const SIGNAL_HTML_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

const CAIRN_SYMBOL_SVG: &str = "<svg viewBox='0 0 24 24' width='24' height='24' aria-hidden='true'>\
<g class='stone'><rect x='6.2' y='11.4' width='11.6' height='4.4' rx='2.2'/><rect x='2.8' y='17.6' width='18.4' height='4.6' rx='2.3'/></g>\
<path class='spark-fill' d='M12 2.6 14.8 5.4 12 8.2 9.2 5.4Z' stroke-width='1' stroke-linejoin='round'/>\
<path class='spark-stroke' d='M6.9 2.2a6 6 0 0 0 0 6.4M17.1 2.2a6 6 0 0 1 0 6.4' fill='none' stroke-width='1.7' stroke-linecap='round'/>\
</svg>";

fn signal_oauth_html(lang: &str, title: &str, body: &str) -> String {
    let title = crate::html::escape_html(title);
    format!(
        "<!doctype html><html lang='{lang}'><head><meta charset='utf-8'>\
         <meta name='viewport' content='width=device-width,initial-scale=1'>\
         <title>{title}</title>\
         <style>\
         :root{{color-scheme:light dark;--bg:#f4f2ec;--card:#fff;--inset:#f9f8f4;--line:#e3dfd5;--ink:#16151d;--muted:#6d6a78;--primary:#14365a;--primary-h:#204b78;--warn:#7a5710;--warn-bg:#fff3c7;--warn-line:#ead48b;--ok:#12806f;--ok-bg:#e1f4f0;--stone:#14365a;--spark:#b8650a;--shadow:0 14px 40px -18px rgba(22,21,29,.16)}}\
         @media(prefers-color-scheme:dark){{:root{{--bg:#0f0f14;--card:#17171e;--inset:#131319;--line:#2a2a35;--ink:#f3f2f7;--muted:#9d9bab;--primary:#2f6ec7;--primary-h:#3a7bd5;--warn:#f3cf7a;--warn-bg:#322a1b;--warn-line:#4d3f24;--ok:#4fc7a8;--ok-bg:#162e29;--stone:#dce6f2;--spark:#f2a93b;--shadow:0 22px 54px -20px rgba(0,0,0,.7)}}}}\
         *{{box-sizing:border-box;margin:0;padding:0}}\
         body{{min-height:100dvh;display:grid;place-items:center;padding:24px 16px;background:radial-gradient(620px 360px at 50% 12%,rgba(47,110,199,.12),transparent 70%),radial-gradient(400px 240px at 58% 8%,rgba(184,101,10,.09),transparent 68%),var(--bg);color:var(--ink);font:400 15px/1.55 system-ui,-apple-system,Segoe UI,Roboto,sans-serif}}\
         main{{width:100%;max-width:416px;background:var(--card);border:1px solid var(--line);border-radius:20px;padding:28px 24px;box-shadow:var(--shadow);text-align:center}}\
         .stone{{fill:var(--stone)}}.spark-fill{{fill:var(--spark);stroke:var(--spark)}}.spark-stroke{{stroke:var(--spark)}}\
         .bridge{{display:flex;align-items:center;justify-content:center;gap:12px;margin-bottom:18px}}\
         .tile{{width:46px;height:46px;border-radius:14px;display:grid;place-items:center;border:1px solid var(--line);background:var(--inset)}}\
         .tile.gh{{background:#16151d;color:#fff;border-color:transparent}}\
         .arrow{{color:var(--muted);font-weight:700}}\
         .badge{{width:52px;height:52px;border-radius:16px;margin:0 auto 16px;display:grid;place-items:center;font-weight:700;font-size:20px}}\
         .badge.ok{{background:var(--ok-bg);color:var(--ok)}}\
         .badge.warn{{background:var(--warn-bg);color:var(--warn);border:1px solid var(--warn-line)}}\
         h1{{font-size:20px;line-height:1.25;letter-spacing:-.02em;margin-bottom:10px}}\
         .lead{{font-size:14px;color:var(--muted);margin-bottom:12px}}\
         .chip{{display:inline-block;padding:6px 14px;border-radius:999px;background:var(--inset);border:1px solid var(--line);font-size:13.5px;margin-bottom:14px;word-break:break-all}}\
         .note{{font-size:13.5px;color:var(--muted);margin-bottom:16px}}\
         .alert{{text-align:left;font-size:12.5px;line-height:1.5;color:var(--warn);background:var(--warn-bg);border:1px solid var(--warn-line);border-radius:12px;padding:12px 14px;margin-bottom:18px}}\
         .btn{{display:inline-flex;align-items:center;justify-content:center;width:100%;min-height:46px;padding:0 18px;border-radius:12px;border:0;font-family:inherit;font-size:14.5px;font-weight:600;line-height:1;text-decoration:none;cursor:pointer}}\
         .btn.primary{{background:var(--primary);color:#fff}}\
         .btn.primary:hover{{background:var(--primary-h)}}\
         .foot{{font-size:12.5px;color:var(--muted);margin-top:14px}}\
         </style></head><body><main>{body}</main></body></html>"
    )
}
