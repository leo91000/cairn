//! Exercise the real workspace, HTTP, public and installation interfaces with a
//! synthetic provider. Only the private browser bridge may return the fixture bytes.
use super::*;

const REQUESTS: &str = "/api/secret-requests";
const REFERENCES: &str = "/api/secret-references";
const FIELD: &str = "op://vault/item/password";

struct Browser {
    f: Fixture,
    app: axum::Router,
    owner: common::RelayContext,
    chat: String,
    account: String,
    lease: String,
}

fn no_values(response: &Value) {
    let encoded = response.to_string();
    for forbidden in [
        "secret-with-no-newline",
        "hidden-secret",
        "ops_fixture",
        "never-release-this-secret",
    ] {
        assert!(!encoded.contains(forbidden));
    }
}

fn target(request: &str) -> Value {
    json!({
        "requestId": request,
        "origin": "https://example.test",
        "selector": "#password",
    })
}

fn handoff(request: &str) -> Value {
    json!({ "action": "fill", "target": target(request) })
}

impl Browser {
    async fn new() -> Self {
        let f = fixture_with_access(true).await;
        let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
        let owner = common::RelayContext::new(&common::relay_fixture::context(&f.s).await);
        let run = cairn_installation::project_workspaces::authorize(&f.s, &f.bearer)
            .await
            .unwrap();
        let chat = text(&run, "chatId").to_owned();
        let account = text(&production_account(&f.s).await, "id").to_owned();
        let pull =
            f.s.browser_profiles
                .handle_channel(&f.s, &f.bearer, &json!({ "action": "pull_start" }))
                .await
                .unwrap();
        Self {
            lease: text(&pull, "leaseId").to_owned(),
            f,
            app,
            owner,
            chat,
            account,
        }
    }

    async fn fill(&self, mut body: Value) -> Result<Value, u16> {
        body["leaseId"] = json!(self.lease);
        self.f
            .s
            .browser_profiles
            .handle_channel(&self.f.s, &self.f.bearer, &body)
            .await
            .map_err(|e| e.status)
    }

    async fn post_as(
        &self,
        user: &common::RelayContext,
        path: &str,
        mut body: Value,
    ) -> (StatusCode, Value) {
        if path == REQUESTS {
            body["chatId"] = json!(self.chat);
        } else {
            body["agentId"] = json!(MAIN_AGENT_ID);
        }
        let request = user
            .authorize(common::request("POST", path))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&self.app, request).await;
        let status = response.status();
        let result = common::read_json(response).await;
        no_values(&result);
        (status, result)
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let (status, result) = self.post_as(&self.owner, path, body).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        result
    }

    async fn workspace(&self, input: Value) -> Value {
        let response = mcp(
            &self.f,
            "tools/call",
            json!({ "name": "secret_request", "arguments": input }),
        )
        .await;
        no_values(&response);
        assert!(!response.to_string().contains("op://"));
        response["result"].clone()
    }

    async fn create(&self, request: &str) -> Value {
        let mut input = target(request);
        input["action"] = "create".into();
        let response = self.workspace(input).await;
        assert_ne!(response["isError"], true, "{response}");
        response["structuredContent"].clone()
    }

    async fn verification(&self, reference: &str) -> Value {
        let result = self
            .post(
                REFERENCES,
                json!({
                    "action": "validate",
                    "accountId": self.account,
                    "reference": reference,
                }),
            )
            .await;
        assert_eq!(result["valid"], true);
        assert!(result["verification"].is_string());
        result["verification"].clone()
    }

    async fn approval(&self, request: &str) -> Value {
        json!({
            "requestId": request,
            "action": "approve",
            "accountId": self.account,
            "reference": FIELD,
            "verification": self.verification(FIELD).await,
        })
    }

    async fn approved(&self) -> String {
        let request = id();
        assert_eq!(self.create(&request).await["status"], "pending");
        let result = self.post(REQUESTS, self.approval(&request).await).await;
        assert_eq!(result["status"], "approved");
        assert!(!result.to_string().contains(FIELD));
        request
    }

    async fn assert_status(&self, request: &str, expected: &str) {
        let workspace = self.workspace(json!({ "action": "list" })).await;
        let visible = &workspace["structuredContent"];
        let http = self.post(REQUESTS, json!({ "action": "list" })).await;
        assert_eq!(*visible, http);
        assert_eq!(http["agentId"], MAIN_AGENT_ID);
        let row = http["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["requestId"] == request)
            .unwrap();
        assert_eq!(row["status"], expected);
        assert!(row.get("accountId").is_none());
        assert!(row.get("reference").is_none());
    }
}

#[tokio::test]
async fn consent_is_atomic_bound_to_the_exact_target_and_usable_only_once() {
    let b = Browser::new().await;
    let before = b.f.s.chat_detail(&b.chat).await.unwrap();
    let request = id();
    let first = b.create(&request).await;
    assert_eq!(first["status"], "pending");
    assert_eq!(first, b.create(&request).await);
    assert_eq!(b.fill(handoff(&request)).await, Err(403));
    for (field, invalid) in [
        ("origin", "https://elsewhere.test"),
        ("selector", "#other"),
        ("origin", "http://example.test"),
        ("origin", "https://example.test/login"),
        ("selector", "body input"),
    ] {
        let mut input = target(&request);
        input["action"] = "create".into();
        input[field] = invalid.into();
        assert_eq!(b.workspace(input).await["isError"], true);
    }
    let list = b.post(REQUESTS, json!({ "action": "list" })).await;
    assert_eq!(list["requests"], json!([first]));

    let body = b.approval(&request).await;
    let (a, c) = tokio::join!(
        b.post_as(&b.owner, REQUESTS, body.clone()),
        b.post_as(&b.owner, REQUESTS, body),
    );
    let mut statuses = [a.0, c.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    b.assert_status(&request, "approved").await;

    for (field, replacement) in [("origin", "https://elsewhere.test"), ("selector", "#other")] {
        let mut altered = handoff(&request);
        altered["target"][field] = replacement.into();
        assert_eq!(b.fill(altered).await, Err(403));
    }
    let mut invalid = handoff(&request);
    invalid["leaseId"] = json!(id());
    assert!(
        b.f.s
            .browser_profiles
            .handle_channel(&b.f.s, &b.f.bearer, &invalid)
            .await
            .is_err()
    );
    invalid["leaseId"] = json!(b.lease);
    let other = common::bearer_for_agent(&b.f.s, MAIN_AGENT_ID, "Different chat").await;
    assert!(
        b.f.s
            .browser_profiles
            .handle_channel(&b.f.s, &other, &invalid)
            .await
            .is_err()
    );
    let (a, c) = tokio::join!(b.fill(handoff(&request)), b.fill(handoff(&request)),);
    assert_ne!(a.is_ok(), c.is_ok());
    assert_eq!(a.or(c).unwrap()["value"], "secret-with-no-newline");
    assert!(b.fill(handoff(&request)).await.is_err());
    b.assert_status(&request, "consumed").await;
    assert_eq!(b.create(&request).await["status"], "consumed");
    let after = b.f.s.chat_detail(&b.chat).await.unwrap();
    no_values(&after);
    for field in ["messages", "questions"] {
        assert_eq!(after[field], before[field]);
    }
    assert!(!after.to_string().contains(&request));
    assert!(
        b.f.s
            .store
            .kv(&format!("secret-use:{}:{request}", b.chat))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn failures_allow_retry_but_revocation_during_a_read_wins() {
    let b = Browser::new().await;
    let request = b.approved().await;
    write_program(&b.f.program, "#!/bin/sh\necho hidden-secret >&2\nexit 1\n");
    let mut body = handoff(&request);
    body["leaseId"] = json!(b.lease);
    let error =
        b.f.s
            .browser_profiles
            .handle_channel(&b.f.s, &b.f.bearer, &body)
            .await
            .unwrap_err();
    no_values(&json!(error.message));
    b.assert_status(&request, "approved").await;
    write_program(&b.f.program, OP);
    assert_eq!(
        b.fill(handoff(&request)).await.unwrap()["value"],
        "secret-with-no-newline"
    );

    let request = b.approved().await;
    let started = b.f.root.path().join("handoff-started");
    let released = b.f.root.path().join("handoff-released");
    write_program(
        &b.f.program,
        &format!(
            "#!/bin/sh\n: > '{}'\nwhile [ ! -f '{}' ]; do /bin/sleep 0.01; done\nprintf never-release-this-secret\n",
            started.display(),
            released.display()
        ),
    );
    let revoke = async {
        wait_for_start(&started, Duration::from_secs(10)).await;
        b.post(
            REQUESTS,
            json!({ "action": "revoke", "requestId": request }),
        )
        .await;
        std::fs::write(&released, "").unwrap();
    };
    let (result, ()) = tokio::join!(b.fill(handoff(&request)), revoke);
    assert!(result.is_err());
    b.assert_status(&request, "revoked").await;
    assert!(b.fill(handoff(&request)).await.is_err());
}

#[tokio::test]
async fn withdrawal_denial_expiry_and_grant_loss_prevent_future_use() {
    let b = Browser::new().await;
    let request = id();
    b.create(&request).await;
    b.post(REQUESTS, json!({ "action": "deny", "requestId": request }))
        .await;
    b.assert_status(&request, "denied").await;
    assert!(b.fill(handoff(&request)).await.is_err());
    let (status, _) = b
        .post_as(&b.owner, REQUESTS, b.approval(&request).await)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let request = b.approved().await;
    b.workspace(json!({ "action": "withdraw", "requestId": request }))
        .await;
    b.assert_status(&request, "withdrawn").await;
    assert!(b.fill(handoff(&request)).await.is_err());

    let request = b.approved().await;
    let key = format!("secret-request:{}:{request}", b.chat);
    let mut expired = b.f.s.store.kv(&key).await.unwrap().unwrap();
    expired["expires_at"] = json!(1);
    b.f.s.store.set(&key, expired, None).await.unwrap();
    b.assert_status(&request, "expired").await;
    assert!(b.fill(handoff(&request)).await.is_err());

    let request = b.approved().await;
    for enabled in [false, true] {
        connections::set_enabled(
            &b.f.s,
            "onepassword",
            &b.account,
            &cairn_contracts::PluginEnabledInput { enabled },
        )
        .await
        .unwrap();
        b.assert_status(&request, "revoked").await;
        assert!(b.fill(handoff(&request)).await.is_err());
    }
}

#[tokio::test]
async fn validation_is_bound_to_the_source_connection_and_current_agent_grant() {
    let b = Browser::new().await;
    let pending = id();
    b.create(&pending).await;
    let approval = b.approval(&pending).await;
    let mut stale = approval.clone();
    stale["reference"] = json!("op://vault/item/other");
    assert_eq!(
        b.post_as(&b.owner, REQUESTS, stale).await.0,
        StatusCode::CONFLICT
    );

    for enabled in [false, true] {
        connections::set_enabled(
            &b.f.s,
            "onepassword",
            &b.account,
            &cairn_contracts::PluginEnabledInput { enabled },
        )
        .await
        .unwrap();
    }
    assert_eq!(
        b.post_as(&b.owner, REQUESTS, approval).await.0,
        StatusCode::CONFLICT
    );
    b.assert_status(&pending, "pending").await;

    let approval = b.approval(&pending).await;
    let approved = b.approved().await;
    b.f.s
        .agent_fixture(
            json!({ "access": { "browser": false, "installation": true } }),
            Some(MAIN_AGENT_ID),
        )
        .await
        .unwrap();
    assert!(!b.post_as(&b.owner, REQUESTS, approval).await.0.is_success());
    let list = b.post(REQUESTS, json!({ "action": "list" })).await;
    assert_eq!(list["requests"].as_array().unwrap().len(), 2);
    for entry in list["requests"].as_array().unwrap() {
        assert_eq!(entry["status"], "revoked");
    }
    assert!(b.fill(handoff(&approved)).await.is_err());
}

#[tokio::test]
async fn only_the_owner_can_approve_and_only_with_an_existing_grant() {
    let b = Browser::new().await;
    let private = save(
        &b.f.s,
        json!({
            "name": "Unshared",
            "enabled": true,
            "secrets": { "token": "ops_fixture" },
        }),
        None,
    )
    .await;
    let request = id();
    b.create(&request).await;
    let member =
        common::RelayContext::new(&common::relay_fixture::member_context(&b.f.s, "member").await);
    for (path, body) in [
        (REQUESTS, b.approval(&request).await),
        (REFERENCES, json!({ "action": "list" })),
    ] {
        assert_eq!(
            b.post_as(&member, path, body).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let mut invalid = b.approval(&request).await;
    invalid["accountId"] = private["id"].clone();
    assert_eq!(
        b.post_as(&b.owner, REQUESTS, invalid).await.0,
        StatusCode::FORBIDDEN
    );
    let list = b.post(REFERENCES, json!({ "action": "list" })).await;
    assert_eq!(list["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(list["accounts"][0]["id"], b.account);
    let validate = json!({
        "action": "validate",
        "accountId": private["id"],
        "reference": FIELD,
    });
    assert_eq!(
        b.post_as(&b.owner, REFERENCES, validate).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        b.workspace(b.approval(&request).await).await["isError"],
        true
    );
    b.f.s
        .chat_send(
            &b.chat,
            json!({ "id": id(), "text": "Yes, I approve the request.", "mode": "queue" }),
        )
        .await
        .unwrap();
    b.assert_status(&request, "pending").await;
    assert!(b.fill(handoff(&request)).await.is_err());
}

#[tokio::test]
async fn reference_browsing_and_validation_return_only_metadata_or_a_verdict() {
    let b = Browser::new().await;
    let mut browse = json!({ "action": "browse", "accountId": b.account });
    let vaults = b.post(REFERENCES, browse.clone()).await;
    assert_eq!(vaults["items"][0]["name"], "Production");
    browse["vault"] = vaults["items"][0]["id"].clone();
    let items = b.post(REFERENCES, browse.clone()).await;
    assert_eq!(items["items"][0]["id"], "item");
    browse["item"] = items["items"][0]["id"].clone();
    let fields = b.post(REFERENCES, browse).await;
    assert_eq!(fields["items"][0]["reference"], FIELD);
    let validate = json!({
        "action": "validate",
        "accountId": b.account,
        "reference": FIELD,
    });
    assert_eq!(b.post(REFERENCES, validate.clone()).await["valid"], true);
    for reference in [
        "password",
        "op://vault//field",
        "op://a/b/c?attribute=value",
    ] {
        let mut malformed = validate.clone();
        malformed["reference"] = reference.into();
        assert_eq!(
            b.post_as(&b.owner, REFERENCES, malformed).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    write_program(&b.f.program, "#!/bin/sh\necho hidden-secret >&2\nexit 1\n");
    let (status, _) = b.post_as(&b.owner, REFERENCES, validate.clone()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let mut save = validate;
    save["action"] = "save".into();
    save["name"] = "Unavailable".into();
    assert_eq!(
        b.post_as(&b.owner, REFERENCES, save).await.0,
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        b.post(REFERENCES, json!({ "action": "list" })).await["profiles"],
        json!([])
    );
}

#[tokio::test]
async fn changing_or_deleting_a_profile_requires_the_current_dependency_set() {
    let b = Browser::new().await;
    let list = json!({ "action": "list" });
    let mut save = json!({
        "action": "save",
        "name": "Login",
        "verification": b.verification(FIELD).await,
        "reference": FIELD,
        "accountId": b.account,
    });
    b.post(REFERENCES, save.clone()).await;
    let original = b.post(REFERENCES, list.clone()).await["profiles"][0].clone();
    assert_eq!(original["dependencies"], json!([]));
    // Duplicating a choice creates an independent reference, with no approval.
    save["name"] = "Copy".into();
    b.post(REFERENCES, save.clone()).await;
    let mut profile = original.clone();
    for action in ["save", "delete"] {
        let request = id();
        b.create(&request).await;
        let mut approval = json!({
            "action": "approve",
            "requestId": request,
            "profileId": profile["profileId"],
            "verification": b.verification(profile["reference"].as_str().unwrap()).await,
            "revision": profile["revision"],
        });
        b.post(REQUESTS, approval.clone()).await;
        b.assert_status(&request, "approved").await;
        let mut edit = if action == "save" {
            let mut change = save.clone();
            change["name"] = "Updated".into();
            change["reference"] = "op://vault/item/other".into();
            change["verification"] = b.verification("op://vault/item/other").await;
            change
        } else {
            json!({ "action": "delete" })
        };
        edit["profileId"] = profile["profileId"].clone();
        edit["revision"] = profile["revision"].clone();
        assert_eq!(
            b.post_as(&b.owner, REFERENCES, edit.clone()).await.0,
            StatusCode::CONFLICT
        );
        let current = b.post(REFERENCES, list.clone()).await;
        let profiles = current["profiles"].as_array().unwrap();
        assert_eq!(profiles.len(), 2);
        let selected = profiles
            .iter()
            .find(|row| row["profileId"] == profile["profileId"])
            .unwrap();
        assert_eq!(
            selected["dependencies"],
            json!([{ "chatId": b.chat, "requestId": request }])
        );
        edit["revision"] = selected["revision"].clone();
        b.post(REFERENCES, edit).await;
        b.assert_status(&request, "revoked").await;
        assert!(b.fill(handoff(&request)).await.is_err());
        let next = id();
        b.create(&next).await;
        approval["requestId"] = next.into();
        assert_eq!(
            b.post_as(&b.owner, REQUESTS, approval).await.0,
            StatusCode::CONFLICT
        );
        let current = b.post(REFERENCES, list.clone()).await;
        let profiles = current["profiles"].as_array().unwrap();
        let other = profiles
            .iter()
            .find(|row| row["profileId"] != original["profileId"])
            .unwrap();
        assert_eq!(other["reference"], FIELD);
        assert_eq!(other["dependencies"], json!([]));
        if action == "save" {
            profile = profiles
                .iter()
                .find(|row| row["profileId"] == original["profileId"])
                .unwrap()
                .clone();
            assert_eq!(profile["reference"], "op://vault/item/other");
        } else {
            assert_eq!(profiles.len(), 1);
        }
    }

    let request = b.approved().await;
    // The local removal must not execute a vault command.
    let marker = b.f.root.path().join("vault-command");
    write_program(
        &b.f.program,
        &format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    );
    connections::remove(&b.f.s, "onepassword", &b.account)
        .await
        .unwrap();
    let current = b.post(REFERENCES, list).await;
    assert_eq!(current["profiles"], json!([]));
    assert_eq!(current["accounts"], json!([]));
    assert!(!marker.exists());
    let mut ungranted = target(&id());
    ungranted["action"] = "create".into();
    assert_eq!(b.workspace(ungranted).await["isError"], true);
    b.assert_status(&request, "revoked").await;
    assert!(b.fill(handoff(&request)).await.is_err());
}

#[tokio::test]
async fn profile_dependencies_distinguish_the_same_request_id_in_two_chats() {
    let mut b = Browser::new().await;
    let verification = b.verification(FIELD).await;
    b.post(
        REFERENCES,
        json!({
            "action": "save",
            "name": "Shared login",
            "accountId": b.account,
            "reference": FIELD,
            "verification": verification,
        }),
    )
    .await;
    let list = json!({ "action": "list" });
    let request = id();
    let first = b.chat.clone();
    for index in 0..2 {
        if index == 1 {
            b.f.bearer = common::bearer_for_agent(&b.f.s, MAIN_AGENT_ID, "Other").await;
            let run = cairn_installation::project_workspaces::authorize(&b.f.s, &b.f.bearer)
                .await
                .unwrap();
            b.chat = text(&run, "chatId").to_owned();
            assert_ne!(first, b.chat);
        }
        let profile = b.post(REFERENCES, list.clone()).await["profiles"][0].clone();
        b.create(&request).await;
        b.post(
            REQUESTS,
            json!({
                "action": "approve",
                "profileId": profile["profileId"],
                "revision": profile["revision"],
                "requestId": request,
                "verification": verification,
            }),
        )
        .await;
    }
    let catalog = b.post(REFERENCES, list.clone()).await;
    let profile = &catalog["profiles"][0];
    let dependencies = profile["dependencies"].as_array().unwrap();
    assert_eq!(dependencies.len(), 2);
    for chat in [&first, &b.chat] {
        assert!(dependencies.contains(&json!({ "chatId": chat, "requestId": request })));
    }
    let public = common::relay_fixture::grant(&b.f.s, &["manage", "read"]).await;
    for (endpoint, token) in [("/mcp", &public), ("/mcp-installation", &b.f.bearer)] {
        let response = common::mcp_tool(
            &b.app,
            endpoint,
            token,
            "manage_secret_references",
            json!({ "action": "list", "agentId": MAIN_AGENT_ID }),
        )
        .await;
        no_values(&response);
        assert_eq!(response["result"]["structuredContent"]["result"], catalog);
    }
    b.post(
        REFERENCES,
        json!({
            "action": "delete",
            "profileId": profile["profileId"],
            "revision": profile["revision"],
        }),
    )
    .await;
    for chat in [first, b.chat.clone()] {
        b.chat = chat;
        assert_eq!(
            b.post(REQUESTS, list.clone()).await["requests"][0]["status"],
            "revoked"
        );
    }
}

#[tokio::test]
async fn both_management_tools_can_validate_and_revoke_but_never_approve() {
    let b = Browser::new().await;
    let public = common::relay_fixture::grant(&b.f.s, &["manage", "run", "read"]).await;
    let profile = json!({
        "action": "validate",
        "agentId": MAIN_AGENT_ID,
        "accountId": b.account,
        "reference": FIELD,
    });
    let requests = "manage_secret_requests";
    let references = "manage_secret_references";
    for (endpoint, token) in [("/mcp", &public), ("/mcp-installation", &b.f.bearer)] {
        let call = |name, args| common::mcp_tool(&b.app, endpoint, token, name, args);
        let result = call(references, profile.clone()).await;
        no_values(&result);
        assert_eq!(
            result["result"]["structuredContent"]["result"]["valid"],
            true
        );
        let mut save = profile.clone();
        save["action"] = json!("save");
        save["name"] = json!("Browser login");
        save["verification"] =
            result["result"]["structuredContent"]["result"]["verification"].clone();
        let saved = call(references, save).await;
        no_values(&saved);
        assert_ne!(saved["result"]["isError"], true, "{saved}");
        let query = json!({ "action": "list", "agentId": MAIN_AGENT_ID });
        let listed = call(references, query.clone()).await;
        no_values(&listed);
        let catalog = &listed["result"]["structuredContent"]["result"];
        assert_eq!(*catalog, b.post(REFERENCES, query).await);
        let choice = &catalog["profiles"][0];
        assert_eq!(choice["reference"], FIELD);
        let deleted = call(
            references,
            json!({
                "action": "delete",
                "agentId": MAIN_AGENT_ID,
                "profileId": choice["profileId"],
                "revision": choice["revision"],
            }),
        )
        .await;
        no_values(&deleted);
        assert_ne!(deleted["result"]["isError"], true);
        let remaining = b.post(REFERENCES, json!({ "action": "list" })).await;
        assert_eq!(remaining["profiles"], json!([]));

        let request = id();
        b.create(&request).await;
        let mut approval = b.approval(&request).await;
        approval["chatId"] = json!(b.chat);
        let denied = call(requests, approval.clone()).await;
        assert_eq!(denied["result"]["isError"], true);
        no_values(&denied);
        assert!(!denied.to_string().contains(FIELD));
        b.assert_status(&request, "pending").await;
        b.post(REQUESTS, approval).await;
        let list = call(requests, json!({ "action": "list", "chatId": b.chat })).await;
        no_values(&list);
        assert!(!list.to_string().contains(FIELD));
        assert_eq!(
            list["result"]["structuredContent"]["result"],
            b.post(REQUESTS, json!({ "action": "list" })).await
        );
        let revoke = call(
            requests,
            json!({
                "action": "revoke",
                "chatId": b.chat,
                "requestId": request,
            }),
        )
        .await;
        assert_ne!(revoke["result"]["isError"], true);
        b.assert_status(&request, "revoked").await;
        assert!(b.fill(handoff(&request)).await.is_err());
    }
    let read = common::relay_fixture::grant(&b.f.s, &["read"]).await;
    let other = common::installation_token(&b.f.s).await;
    for (endpoint, token) in [("/mcp", &read), ("/mcp-installation", &other)] {
        let denied = common::mcp_tool(&b.app, endpoint, token, references, profile.clone()).await;
        no_values(&denied);
        assert_eq!(denied["result"]["isError"], true);
    }
}
