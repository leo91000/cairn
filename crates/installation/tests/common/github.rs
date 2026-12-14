//! A local GitHub for the bundled GitHub package: plugin HTTP for its declared hosts
//! is routed here. Answers come from `github-state.json` beside the responses folder,
//! then from files named after endpoints (`/`, `?`, `=` and `%` as `_`), and every
//! request is recorded with the token it carried.
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use cairn_installation::{service::Service, validation::text};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinHandle;

pub const USER_TOKEN: &str = "gho_fixture_device_token_1234567890";

pub struct Github {
    pub origin: String,
    calls: Arc<Mutex<Vec<Value>>>,
    root: PathBuf,
    _server: JoinHandle<()>,
}

impl Github {
    /// Serves answers kept under `root` (`github-state.json`, `github/…`).
    pub async fn start(root: &Path) -> Self {
        std::fs::create_dir_all(root.join("github")).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let state = (root.to_owned(), calls.clone());
        let app = Router::new().fallback(move |request: Request<Body>| {
            let (root, calls) = state.clone();
            async move { answer(&root, &calls, request).await }
        });
        let (origin, server) = super::serve_locally(app).await;
        Self {
            origin,
            calls,
            root: root.to_owned(),
            _server: server,
        }
    }

    /// Routes a service's plugin HTTP here and runs its workers from the built binary.
    pub fn attach(&self, s: &Service) {
        s.plugins.route_http_to(Some(self.origin.clone()));
        s.plugins.use_worker(
            option_env!("CARGO_BIN_EXE_cairn")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("CAIRN_TEST_CODE_WORKER").map(PathBuf::from))
                .unwrap_or_else(|| {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/cairn")
                }),
        );
    }

    pub fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }

    /// Discards setup traffic before observing the requests under test.
    pub fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    pub fn state(&self, value: &Value) {
        std::fs::write(self.root.join("github-state.json"), value.to_string()).unwrap();
    }

    pub fn blob_size(&self, id: &str) -> usize {
        let name = format!("repos_fixture_skills_git_blobs_{id}");
        let response: Value =
            serde_json::from_slice(&std::fs::read(self.root.join("github").join(name)).unwrap())
                .unwrap();
        STANDARD.decode(text(&response, "content")).unwrap().len()
    }

    /// Answers `endpoint` (as `repos/x/y?recursive=1`) with `value`.
    pub fn respond(&self, endpoint: &str, value: &Value) {
        let name = endpoint.replace(['/', '?', '=', '%'], "_");
        std::fs::write(self.root.join("github").join(name), value.to_string()).unwrap();
    }
}

/// A GitHub instance saved through the package's own form, granted to `agents`.
pub async fn instance(s: &Service, name: &str, token: &str, agents: &[&str]) -> String {
    let saved = super::save_plugin(
        s,
        "github",
        &json!({ "name": name, "enabled": true, "token": token, "agentIds": agents }),
        None,
    )
    .await
    .unwrap();
    text(&saved, "id").to_owned()
}

fn state(root: &Path) -> Value {
    std::fs::read(root.join("github-state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}))
}

fn json_response(status: StatusCode, value: &Value) -> Response {
    (
        status,
        [
            ("content-type", "application/json"),
            ("x-oauth-scopes", "repo, workflow, read:org"),
            ("x-ratelimit-remaining", "4999"),
        ],
        value.to_string(),
    )
        .into_response()
}

fn not_found() -> Response {
    json_response(StatusCode::NOT_FOUND, &json!({ "message": "Not Found" }))
}

async fn answer(root: &Path, calls: &Mutex<Vec<Value>>, request: Request<Body>) -> Response {
    let method = request.method().to_string();
    let uri = request.uri().clone();
    let path = uri.path().trim_start_matches('/').to_owned();
    let full = uri.path_and_query().map_or(path.clone(), |value| {
        value.as_str().trim_start_matches('/').to_owned()
    });
    let headers = request.headers().clone();
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim_start_matches("Bearer ").to_owned());
    let bytes = to_bytes(request.into_body(), 1_000_000)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    calls.lock().unwrap().push(json!({
        "method": method,
        "path": full,
        "token": token,
        "body": if body.is_null() { json!(String::from_utf8_lossy(&bytes)) } else { body.clone() },
        "accept": headers.get("accept").and_then(|value| value.to_str().ok()),
        "userAgent": headers.get("user-agent").and_then(|value| value.to_str().ok()),
        "ifNoneMatch": headers.get("if-none-match").and_then(|value| value.to_str().ok()),
        "ifModifiedSince": headers.get("if-modified-since").and_then(|value| value.to_str().ok()),
    }));
    let state = state(root);
    if full.contains("/git/blobs/")
        && let Some(delay) = state["blobDelay"].as_u64()
    {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }

    if let Some(gate) = state.get("gate")
        && gate["path"] == full.as_str()
    {
        std::fs::write(text(gate, "started"), "").unwrap();
        while !Path::new(text(gate, "released")).exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    while state["waitForRelease"] == true && !root.join("github-release").exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if let Some(delay) = state["delay"].as_u64().filter(|delay| *delay > 0) {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    if state["error"] == true {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "fixture-secret-must-not-leak",
        )
            .into_response();
    }

    if path == "graphql" && state["graphqlSecondaryLimited"] == true {
        return json_response(
            StatusCode::OK,
            &json!({ "errors": [{ "message": "You have exceeded a secondary rate limit." }] }),
        );
    }

    if path == "graphql" && state["graphqlPrimaryLimited"] == true {
        let reset = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 900;
        let mut response = json_response(
            StatusCode::OK,
            &json!({"errors": [{"type": "RATE_LIMITED"}]}),
        );
        response
            .headers_mut()
            .insert("x-ratelimit-remaining", "0".parse().unwrap());
        response
            .headers_mut()
            .insert("x-ratelimit-reset", reset.into());
        response
            .headers_mut()
            .insert("retry-after", "5".parse().unwrap());
        return response;
    }

    // Device sign-in.
    if path == "login/device/code" {
        return json_response(
            StatusCode::OK,
            &json!({
                "device_code": "fixture-device-code",
                "user_code": "WDJB-MJHT",
                "verification_uri": "https://github.com/login/device",
                "expires_in": 900,
                "interval": 1,
            }),
        );
    }
    if path == "login/oauth/access_token" {
        let answer = match state["device"].as_str() {
            Some("approved") => {
                json!({ "access_token": USER_TOKEN, "token_type": "bearer", "scope": "repo,workflow,read:org" })
            }
            Some("denied") => json!({ "error": "access_denied" }),
            _ => json!({ "error": "authorization_pending" }),
        };
        return json_response(StatusCode::OK, &answer);
    }

    if path == state["denyPullConfirmation"].as_str().unwrap_or("!") {
        return json_response(StatusCode::FORBIDDEN, &json!({}));
    }
    if path
        == state["secondaryPullConfirmationLimit"]
            .as_str()
            .unwrap_or("!")
    {
        return json_response(
            StatusCode::FORBIDDEN,
            &json!({ "message": "You have exceeded a secondary rate limit." }),
        );
    }
    if path
        == state["throttleFirstPullConfirmation"]
            .as_str()
            .unwrap_or("!")
        && calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call["path"] == path.as_str())
            .count()
            == 1
    {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "1")]).into_response();
    }

    let file = root
        .join("github")
        .join(full.replace(['/', '?', '=', '%'], "_"));
    if let Ok(contents) = std::fs::read(&file) {
        let value: Value = serde_json::from_slice(&contents).unwrap();
        let raw = headers
            .get("accept")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|accept| accept.contains("raw"));
        if raw && value["encoding"] == "base64" {
            let content = text(&value, "content").replace(['\n', ' '], "");
            return (StatusCode::OK, STANDARD.decode(content).unwrap()).into_response();
        }
        // Validators follow the answer's content, as GitHub's do: asking again with
        // them about an unchanged answer is a 304 without a body.
        let digest = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            contents.hash(&mut hasher);
            hasher.finish()
        };
        let etag = format!("W/\"{digest:016x}\"");
        let modified = format!(
            "Sat, 28 Nov 2026 10:{:02}:{:02} GMT",
            digest % 60,
            (digest / 60) % 60
        );
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        if header("if-none-match") == Some(etag.as_str())
            || header("if-modified-since") == Some(modified.as_str())
        {
            return (StatusCode::NOT_MODIFIED, [("etag", etag)]).into_response();
        }
        let mut response = json_response(StatusCode::OK, &value);
        let answer = response.headers_mut();
        answer.insert("etag", etag.parse().unwrap());
        answer.insert("last-modified", modified.parse().unwrap());
        if let Some(interval) = state["pollInterval"].as_u64() {
            answer.insert("x-poll-interval", interval.to_string().parse().unwrap());
        }
        // The hour's requests left, reset in half an hour.
        if let Some(remaining) = state["rateLimitRemaining"].as_u64() {
            let reset = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 1800;
            answer.insert("x-ratelimit-remaining", remaining.into());
            answer.insert("x-ratelimit-reset", reset.into());
        }
        return response;
    }

    if path == "user" {
        if token
            .as_deref()
            .is_some_and(|token| token.starts_with("revoked"))
        {
            return json_response(
                StatusCode::UNAUTHORIZED,
                &json!({ "message": "Bad credentials" }),
            );
        }
        let user = state
            .get("user")
            .cloned()
            .unwrap_or_else(|| json!({ "login": "octo", "id": 583231, "name": "Octo Cat" }));
        return json_response(StatusCode::OK, &user);
    }
    if path == "user/repos" {
        return json_response(StatusCode::OK, state.get("repos").unwrap_or(&json!([])));
    }
    if path == "graphql" && text(&body, "query").contains("CairnPullRequestRefs") {
        let variables = &body["variables"];
        let repository = format!("{}/{}", text(variables, "owner"), text(variables, "name"));
        let mut pr = state["myPulls"]
            .as_array()
            .and_then(|nodes| {
                nodes.iter().find(|node| {
                    node["number"] == variables["number"]
                        && node["repository"]["nameWithOwner"] == repository
                })
            })
            .cloned()
            .unwrap_or_default();
        if state["removeLiveHead"] == variables["number"] {
            pr["headRef"] = Value::Null;
        }
        if state["liveClean"] == variables["number"] {
            pr["mergeable"] = json!("MERGEABLE");
        }
        if state["liveConflict"] == variables["number"] {
            pr["mergeable"] = json!("CONFLICTING");
        }
        return json_response(
            StatusCode::OK,
            &json!({ "data": {
                "viewer": state["user"],
                "repository": { "isArchived": pr["repository"]["isArchived"], "pullRequest": pr },
            } }),
        );
    }
    // GitHub preserves the index of nodes with partially withheld fields in its error path.
    let withhold = |mut pull: Value, mut path: Vec<Value>, errors: &mut Vec<Value>| {
        if pull == "unreadable" {
            pull = Value::Null;
        } else if let Some(field) = pull
            .as_object_mut()
            .and_then(|fields| fields.remove("$withheld"))
        {
            let field = field.as_str().unwrap().to_owned();
            pull[&field] = Value::Null;
            path.push(field.into());
        } else {
            return pull;
        }
        errors.push(json!({
            "type": "FORBIDDEN", "path": path,
            "message": "Resource protected by organization SAML enforcement.",
        }));
        pull
    };
    if path == "graphql" && text(&body, "query").contains("CairnMyPullRequests") {
        let variables = &body["variables"];
        let nodes = state["myPulls"].as_array().unwrap();
        let start = variables["after"]
            .as_str()
            .map_or(0, |cursor| cursor.parse::<usize>().unwrap());
        if state["myPullDeferCursor"].as_u64() == Some(start as u64) {
            return json_response(StatusCode::SERVICE_UNAVAILABLE, &json!({}));
        }
        let page_size = variables["first"].as_u64().unwrap() as usize;
        let end = (start + page_size).min(nodes.len());
        let mut errors = Vec::new();
        let page: Vec<_> = nodes[start..end]
            .iter()
            .enumerate()
            .map(|(index, node)| {
                withhold(
                    node.clone(),
                    vec![
                        json!("viewer"),
                        json!("pullRequests"),
                        json!("nodes"),
                        json!(index),
                    ],
                    &mut errors,
                )
            })
            .collect();
        return json_response(
            StatusCode::OK,
            &json!({"data": {"viewer": {
                "login": state["user"]["login"],
                "pullRequests": {
                    "nodes": page,
                    "pageInfo": { "hasNextPage": end < nodes.len(), "endCursor": end.to_string() },
                },
            }}, "errors": errors }),
        );
    }
    // Pull request reads answer from `pulls` ("owner/name#number": successive answers)
    // and `openPulls` ("owner/name:base": successive lists), the last answer repeating.
    if path == "graphql" && text(&body, "query").contains("CairnP") {
        let variables = &body["variables"];
        let repository = format!("{}/{}", text(variables, "owner"), text(variables, "name"));
        let earlier = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| {
                call["path"] == "graphql"
                    && call["body"]["variables"]["owner"] == variables["owner"]
                    && call["body"]["variables"]["name"] == variables["name"]
                    && call["body"]["variables"]["number"] == variables["number"]
                    && call["body"]["variables"]["base"] == variables["base"]
                    && call["body"]["variables"]["after"].is_null()
            })
            .count();
        let answer = |answers: &Value| {
            let answers = answers.as_array().cloned().unwrap_or_default();
            answers
                .get(
                    earlier
                        .saturating_sub(1)
                        .min(answers.len().saturating_sub(1)),
                )
                .cloned()
        };
        let mut errors = Vec::new();
        let data = if let Some(number) = variables["number"].as_u64() {
            answer(&state["pulls"][format!("{repository}#{number}")]).map(|pull| {
                let pull = withhold(
                    pull,
                    vec![json!("repository"), json!("pullRequest")],
                    &mut errors,
                );
                json!({ "repository": { "nameWithOwner": repository, "pullRequest": pull } })
            })
        } else {
            let key = format!("{repository}:{}", variables["base"].as_str().unwrap_or("*"));
            answer(&state["openPulls"][key]).map(|nodes| {
                let nodes = nodes.as_array().cloned().unwrap_or_default();
                let start: usize = variables["after"]
                    .as_str()
                    .map_or(0, |cursor| cursor.parse().unwrap());
                let first = variables["first"].as_u64().unwrap() as usize;
                let end = (start + first).min(nodes.len());
                let page: Vec<Value> = nodes[start..end]
                    .iter()
                    .enumerate()
                    .map(|(index, node)| {
                        let path = vec![
                            json!("repository"),
                            json!("pullRequests"),
                            json!("nodes"),
                            json!(index),
                        ];
                        withhold(node.clone(), path, &mut errors)
                    })
                    .collect();
                json!({ "repository": { "nameWithOwner": repository, "pullRequests": {
                    "pageInfo": { "hasNextPage": end < nodes.len(), "endCursor": end.to_string() },
                    "nodes": page,
                } } })
            })
        };
        return match data {
            Some(data) if errors.is_empty() => {
                json_response(StatusCode::OK, &json!({ "data": data }))
            }
            Some(data) => json_response(StatusCode::OK, &json!({ "data": data, "errors": errors })),
            None => json_response(
                StatusCode::OK,
                &json!({ "data": { "repository": null }, "errors": [{ "type": "NOT_FOUND", "message": "Could not resolve to a Repository." }] }),
            ),
        };
    }
    if path == "graphql" && state.get("pr").is_some() {
        if state["graphqlError"] == true {
            return json_response(
                StatusCode::OK,
                &json!({ "errors": [{ "message": "fixture-secret-must-not-leak" }] }),
            );
        }
        let query = text(&body, "query");
        let cursor = body["variables"]["cursor"].as_str();
        let pr = match cursor {
            Some(cursor) => state["pages"][cursor].clone(),
            None if !query.contains("contexts(") => state["finalPr"].clone(),
            None => state["pr"].clone(),
        };
        let pr = if pr.is_null() {
            state["pr"].clone()
        } else {
            pr
        };
        return json_response(
            StatusCode::OK,
            &json!({ "data": { "repository": { "pullRequest": pr } } }),
        );
    }
    if path.contains("/rules/branches/") {
        let page = uri
            .query()
            .and_then(|query| {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("page="))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "1".into());
        let earlier = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| text(call, "path").contains("/rules/branches/"))
            .count();
        let rules = state["rulePages"]
            .get(&page)
            .cloned()
            .or_else(|| {
                (earlier > 1)
                    .then(|| state["rulesAfter"].clone())
                    .filter(|v| !v.is_null())
            })
            .or_else(|| state.get("rules").cloned())
            .unwrap_or_else(|| json!([]));
        return json_response(StatusCode::OK, &rules);
    }
    if path.contains("/actions/runs/") && state.get("response").is_some() {
        return json_response(StatusCode::OK, &state["response"]);
    }
    if let Some(name) = path.strip_prefix("repos/")
        && name.matches('/').count() == 1
        && let Some(repository) = state["repositories"].get(name)
    {
        return json_response(StatusCode::OK, repository);
    }
    not_found()
}
