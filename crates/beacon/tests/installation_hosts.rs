mod common;

use cairn_beacon::InstallationHosts;
use common::{Fixture, login};
use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx_core::{query::query, query_as::query_as};

async fn claim(app: &Fixture, cookie: &str, session: &Value) -> (String, String) {
    let code: Value = app
        .authenticated(
            cookie,
            session,
            Method::POST,
            "/api/installations/claim-code",
        )
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let identity: Value = app
        .post(
            "/api/relay/claim",
            json!({
                "code": code["code"],
                "name": "Hosted installation",
                "protocol": cairn_protocol::PROTOCOL_VERSION,
            }),
        )
        .await
        .json()
        .await
        .unwrap();
    let id = identity["installationId"].as_str().unwrap().to_owned();
    let (slug,): (String,) = query_as("SELECT slug FROM installations WHERE id=$1")
        .bind(&id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    (id, slug)
}

#[tokio::test]
async fn registered_hosts_share_the_same_session_but_cannot_target_another_installation() {
    let app = Fixture::with_subdomains().await;
    let (cookie, session) = login(&app, "host-owner@example.test").await;
    let (id, slug) = claim(&app, &cookie, &session).await;
    let (other, _) = claim(&app, &cookie, &session).await;
    let origin = app
        .browser_origin
        .replace("cairn.localhost", &format!("{slug}.cairn.localhost"));
    let authority = reqwest::Url::parse(&origin).unwrap().authority().to_owned();
    let hosted = |method: Method, path: &str| {
        app.client
            .request(method, format!("{}{path}", app.url))
            .header("host", &authority)
            .header("origin", &origin)
            .header("cookie", &cookie)
            .header("x-csrf-token", session["csrf"].as_str().unwrap())
    };
    let response = hosted(Method::GET, "/api/account/session")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .next()
            .is_none()
    );
    let current: Value = response.json().await.unwrap();
    assert_eq!(current["account"]["id"], session["account"]["id"]);
    assert_eq!(
        hosted(Method::PATCH, &format!("/api/installations/{id}"))
            .json(&json!({ "name": "Renamed" }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        hosted(Method::PATCH, &format!("/api/installations/{other}"))
            .json(&json!({ "name": "Crossed host" }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        hosted(Method::POST, "/api/account/passkeys/login/start")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        hosted(Method::GET, "/api/account/notifications")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let bad_origin = hosted(Method::PATCH, &format!("/api/installations/{id}"))
        .header("origin", &app.browser_origin)
        .json(&json!({ "name": "Wrong origin" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);
    let cross_site_stream = hosted(
        Method::GET,
        &format!("/api/installations/{id}/direct/unknown/events"),
    )
    .header("origin", "https://evil.example")
    .send()
    .await
    .unwrap();
    assert_eq!(cross_site_stream.status(), StatusCode::FORBIDDEN);
    let (sessions,): (i64,) = query_as("SELECT count(*) FROM web_sessions")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(sessions, 1);
    assert_eq!(
        hosted(Method::POST, "/api/account/logout")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let after: Value = app
        .authenticated(&cookie, &session, Method::GET, "/api/account/session")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["authenticated"], false);
    app.close().await;
}

#[tokio::test]
async fn reading_the_session_keeps_the_proof_deadline_and_rejects_unknown_hosts() {
    let app = Fixture::with_subdomains().await;
    let (cookie, session) = login(&app, "cookie-owner@example.test").await;
    let (before,): (String,) = query_as(
        "SELECT concat(digest,':',csrf,':',expires_at,':',last_proof_at) FROM web_sessions",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    let response = app
        .authenticated(&cookie, &session, Method::GET, "/api/account/session")
        .send()
        .await
        .unwrap();
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .next()
            .is_none()
    );
    let (after,): (String,) = query_as(
        "SELECT concat(digest,':',csrf,':',expires_at,':',last_proof_at) FROM web_sessions",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(before, after);
    let port = reqwest::Url::parse(&app.browser_origin)
        .unwrap()
        .port()
        .unwrap();
    for host in [
        format!("unknown.cairn.localhost:{port}"),
        format!("a.b.cairn.localhost:{port}"),
        format!("cairn.localhost.evil.test:{port}"),
        "cairn.localhost:1".into(),
    ] {
        let response = app
            .client
            .get(format!("{}/api/account/session", app.url))
            .header("host", host)
            .header("cookie", &cookie)
            .header(
                "x-forwarded-host",
                reqwest::Url::parse(&app.browser_origin)
                    .unwrap()
                    .authority(),
            )
            .send()
            .await
            .unwrap();
        assert!(matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::MISDIRECTED_REQUEST
        ));
    }
    let response = app
        .authenticated(
            &format!("{cookie}; cairn_session=different"),
            &session,
            Method::GET,
            "/api/account/session",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    query("DELETE FROM web_sessions")
        .execute(&app.pool)
        .await
        .unwrap();
    app.close().await;
}

#[test]
fn production_cookies_require_https_and_scope_only_the_shared_session() {
    assert!(InstallationHosts::new("http://cairn.example", true).is_err());
    assert!(InstallationHosts::new("http://127.0.0.1:4311", true).is_err());
    assert!(InstallationHosts::new("http://localhost:4311", true).is_err());
    let hosts = InstallationHosts::new("https://cairn.example", true).unwrap();
    let shell = hosts.shell("<div id=\"app\" data-beacon></div>");
    assert!(shell.contains("data-beacon-origin=\"https://cairn.example\""));
    assert!(shell.contains("data-beacon-subdomains=\"true\""));
}

#[tokio::test]
async fn only_the_owner_can_change_the_host_and_old_links_follow_the_current_name() {
    let app = Fixture::with_subdomains().await;
    let (cookie, session) = login(&app, "owner@example.test").await;
    assert_eq!(session["installationSubdomains"], true);
    let (id, original) = claim(&app, &cookie, &session).await;
    let (other, taken) = claim(&app, &cookie, &session).await;
    let (member_cookie, member) = login(&app, "member@example.test").await;
    query("INSERT INTO installation_members (installation_id, account_id) VALUES ($1, $2)")
        .bind(&id)
        .bind(member["account"]["id"].as_str().unwrap())
        .execute(&app.pool)
        .await
        .unwrap();

    let endpoint = format!("/api/installations/{id}/subdomain");
    let origin = reqwest::Url::parse(&app.browser_origin).unwrap();
    let host = |name: &str| format!("{name}.{}", origin.authority());
    let save = |target: &str, slug: &str| {
        app.authenticated(
            &cookie,
            &session,
            Method::PUT,
            &format!("/api/installations/{target}/subdomain"),
        )
        .json(&json!({ "slug": slug }))
    };
    let member_request = app
        .authenticated(&member_cookie, &member, Method::PUT, &endpoint)
        .json(&json!({ "slug": "leo" }));
    assert_eq!(
        member_request.send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    for (header, value) in [
        ("origin", "https://other.example"),
        ("x-csrf-token", "wrong"),
    ] {
        let mut request = save(&id, "leo").build().unwrap();
        request.headers_mut().insert(header, value.parse().unwrap());
        assert_eq!(
            app.client.execute(request).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    for slug in ["api", "-bad", "Bad", "a.b"] {
        assert_eq!(
            save(&id, slug).send().await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        save(&id, &taken).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        save(&id, "leo").send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        save(&id, "leo-2").send().await.unwrap().status(),
        StatusCode::OK
    );

    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let visit = |authority: String, path: &str| {
        browser
            .get(format!("{}{path}", app.url))
            .header("host", authority)
    };
    let path = "/chats/demo?x=a%2Bb&x=2";
    for alias in [&original[..], "leo"] {
        assert_eq!(
            save(&other, alias).send().await.unwrap().status(),
            StatusCode::CONFLICT
        );
        let response = visit(host(alias), path).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            response.headers()[header::LOCATION],
            format!("http://{}{path}", host("leo-2"))
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");

        let stale_write = browser
            .put(format!("{}{endpoint}", app.url))
            .header("host", host(alias))
            .header("origin", format!("http://{}", host(alias)))
            .header("cookie", &cookie)
            .header("x-csrf-token", session["csrf"].as_str().unwrap())
            .json(&json!({ "slug": "stale" }))
            .send()
            .await
            .unwrap();
        assert_eq!(stale_write.status(), StatusCode::NOT_FOUND);
        assert!(!stale_write.headers().contains_key(header::LOCATION));

        let legacy = visit(
            origin.authority().into(),
            &format!("/installations/{alias}{path}"),
        )
        .send()
        .await
        .unwrap();
        assert_eq!(
            legacy.headers()[header::LOCATION],
            format!("{}/installations/leo-2{path}", app.browser_origin)
        );
        assert_eq!(
            visit(host(alias), "/api/account/session")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }

    assert_eq!(
        save(&id, "leo").send().await.unwrap().status(),
        StatusCode::OK
    );
    for invalid in ["sub.leo", "leo.cairn.localhost.evil", "%6ceo"] {
        assert_eq!(
            visit(host(invalid), path).send().await.unwrap().status(),
            StatusCode::MISDIRECTED_REQUEST
        );
    }
    let current: Value = visit(host("leo"), "/api/account/session")
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(current["installations"][0]["id"], id);
    assert_eq!(current["installations"][0]["slug"], "leo");
    app.close().await;
}

#[tokio::test]
async fn concurrent_claims_and_ownership_changes_never_recycle_an_address() {
    let app = Fixture::with_subdomains().await;
    let (cookie, session) = login(&app, "first@example.test").await;
    let (first, _) = claim(&app, &cookie, &session).await;
    let (second, _) = claim(&app, &cookie, &session).await;
    let reserve = |id: &str| {
        app.authenticated(
            &cookie,
            &session,
            Method::PUT,
            &format!("/api/installations/{id}/subdomain"),
        )
        .json(&json!({ "slug": "shared" }))
        .send()
    };
    let (a, b) = tokio::join!(reserve(&first), reserve(&second));
    let (winner, other) = match (a.unwrap().status(), b.unwrap().status()) {
        (StatusCode::OK, StatusCode::CONFLICT) => (first, second),
        (StatusCode::CONFLICT, StatusCode::OK) => (second, first),
        statuses => panic!("unexpected results: {statuses:?}"),
    };
    query("UPDATE installations SET owner_id=NULL WHERE id=$1")
        .bind(&winner)
        .execute(&app.pool)
        .await
        .unwrap();
    let (next_cookie, next) = login(&app, "next@example.test").await;
    let (new_slug,): (String,) =
        query_as("UPDATE installations SET owner_id=$1 WHERE id=$2 RETURNING slug")
            .bind(next["account"]["id"].as_str().unwrap())
            .bind(&winner)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_ne!(new_slug, "shared");
    let reused = app
        .authenticated(
            &next_cookie,
            &next,
            Method::PUT,
            &format!("/api/installations/{winner}/subdomain"),
        )
        .json(&json!({ "slug": "shared" }))
        .send()
        .await
        .unwrap();
    assert_eq!(reused.status(), StatusCode::CONFLICT);

    query("DELETE FROM installations WHERE id=$1")
        .bind(&winner)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        reserve(&other).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let forgotten = app
        .authenticated(
            &cookie,
            &session,
            Method::PUT,
            &format!("/api/installations/{other}/subdomain"),
        )
        .json(&json!({ "slug": new_slug }))
        .send()
        .await
        .unwrap();
    assert_eq!(forgotten.status(), StatusCode::CONFLICT);
    app.close().await;
}

#[tokio::test]
async fn path_only_beacon_keeps_the_generated_slug() {
    let app = Fixture::new().await;
    let (cookie, session) = login(&app, "path@example.test").await;
    assert_eq!(session["installationSubdomains"], false);
    let (id, _) = claim(&app, &cookie, &session).await;
    let response = app
        .authenticated(
            &cookie,
            &session,
            Method::PUT,
            &format!("/api/installations/{id}/subdomain"),
        )
        .json(&json!({ "slug": "leo" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    app.close().await;
}

#[tokio::test]
async fn previous_hosts_preserve_logout_and_expiry_without_serving_installation_data() {
    let app = Fixture::with_subdomains().await;
    let (cookie, session) = login(&app, "tab@example.test").await;
    let (id, original) = claim(&app, &cookie, &session).await;
    let endpoint = format!("/api/installations/{id}/subdomain");
    let save = |slug: &str| {
        app.authenticated(&cookie, &session, Method::PUT, &endpoint)
            .json(&json!({ "slug": slug }))
            .send()
    };

    assert_eq!(
        save("little-star-93663586").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(save("new-address").await.unwrap().status(), StatusCode::OK);
    assert_eq!(save(&original).await.unwrap().status(), StatusCode::OK);
    let central = reqwest::Url::parse(&app.browser_origin).unwrap();
    let host = format!("new-address.{}", central.authority());
    let origin = format!("http://{host}");
    let status = || {
        app.client
            .get(format!("{}/api/installations", app.url))
            .header("host", &host)
            .header("cookie", &cookie)
            .send()
    };
    let logout = |source: &str, csrf: &str| {
        app.client
            .post(format!("{}/api/account/logout", app.url))
            .header("host", &host)
            .header("cookie", &cookie)
            .header("origin", source)
            .header("x-csrf-token", csrf)
            .send()
    };

    let moved = status().await.unwrap();
    assert_eq!(moved.status(), StatusCode::GONE);
    assert_eq!(
        moved.json::<Value>().await.unwrap(),
        json!({ "error": "Installation address changed" })
    );
    let csrf = session["csrf"].as_str().unwrap();
    assert_eq!(
        logout(&app.browser_origin, csrf).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        logout(&origin, "wrong").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        logout(&origin, csrf).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(status().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    app.close().await;
}
