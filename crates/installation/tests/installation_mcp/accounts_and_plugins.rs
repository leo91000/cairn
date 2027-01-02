use super::*;

#[tokio::test]
async fn plugin_preparation_cannot_publish_after_instance_or_agent_revocation() {
    for operation in ["form", "test", "save"] {
        for revoke_grant in [false, true] {
            let root = TempDir::new().unwrap();
            let s = service(&root).await;
            s.plugins
                .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
            let main = enabled_main(&s).await;
            let (_, client) = active_run(&s, &main).await;
            let (started, release, server) = common::plugin_check_barrier(&s).await;
            let installed = common::package_install(&s,&json!({
                "manifest": {
                    "id": "fenced", "name": "Fenced", "version": "1", "apiVersion": 2,
                    "capabilities": ["http"], "hosts": ["api.example.test"], "agentAccess": {},
                    "instanceForm": true, "instanceTest": true,
                    "settings": [
                        { "key": "check", "title": "Check", "type": "boolean", "default": false },
                        { "key": "apiKey", "title": "API key", "type": "secret", "required": true }
                    ]
                },
                "source": "local function check() cairn.http.request({ url = 'https://api.example.test/check' }) end return { form = function(input) if input.values.check then check() end return {} end, test = function() check(); return { ok = true, message = 'Checked' } end }"
            })).await.unwrap();
            common::package_approve(&s, "fenced", "1", text(&installed, "digest"))
                .await
                .unwrap();
            let initial = json!({ "name": "Initial", "enabled": true, "settings": { "check": false }, "secrets": { "apiKey": "synthetic-one" }, "agentIds": [MAIN_AGENT_ID] });
            let saved = common::save_plugin(&s, "fenced", &initial, None)
                .await
                .unwrap();
            let instance = saved["id"].as_str().unwrap();
            let key = cairn_installation::plugins::connections::secrets_key(instance);
            let secret_before = s.vault.get(&key).await.unwrap();
            let mut args =
                json!({ "kind": operation, "pluginId": "fenced", "instanceId": instance });
            if operation == "form" {
                args["data"] = json!({ "settings": { "check": true }, "secrets": {}, "revision": saved["revision"] });
            }
            if operation == "save" {
                args["data"] = json!({
                    "name": "Stale edit",
                    "enabled": true,
                    "settings": { "check": true },
                    "secrets": { "apiKey": "synthetic-two" },
                    "revision": saved["revision"],
                });
            }
            let revoke = async {
                started.notified().await;
                if revoke_grant {
                    s.agent_fixture(json!({ "plugins": [] }), Some(MAIN_AGENT_ID))
                        .await
                        .unwrap();
                } else {
                    let mut edit = initial.clone();
                    edit.as_object_mut().unwrap().remove("agentIds");
                    edit["name"] = json!("Owner edit");
                    common::save_plugin(&s, "fenced", &edit, Some(instance))
                        .await
                        .unwrap();
                }
                release.notify_one();
            };
            let (response, ()) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                tokio::join!(
                    Box::pin(client.call("manage_plugin", args)),
                    Box::pin(revoke)
                )
            })
            .await
            .unwrap();
            assert_eq!(
                response["result"]["isError"], true,
                "{operation}, grant={revoke_grant}: {response}"
            );
            let current = s.store.plugin_instance(instance).await.unwrap().unwrap();
            assert_ne!(current.name, "Stale edit");
            assert_eq!(current.settings["check"], false);
            assert_eq!(
                s.vault.get(&key).await.unwrap(),
                secret_before,
                "A refused save must not rotate the secret"
            );
            server.abort();
        }
    }
}

#[tokio::test]
async fn package_and_program_capabilities_share_discovery_scopes_and_owner_refusals() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    s.plugins
        .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    for internal in [false, true] {
        let read = client.caller(internal, &["read"]);
        let manage = client.caller(internal, &["manage"]);
        let catalog = read("list_plugins", json!({})).await;
        let mut ids = result(&catalog)["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, vec!["discord", "github", "gmail", "onepassword"]);
        let programs = read("list_plugin_programs", json!({ "pluginId": "onepassword" })).await;
        assert_eq!(result(&programs)["programs"][0]["name"], "op");
        for (name, input) in [
            (
                "approve_plugin_package",
                json!({"pluginId":"fixture","version":"1","digest":"a".repeat(64)}),
            ),
            (
                "prepare_plugin_program",
                json!({"kind":"install","pluginId":"onepassword","program":"op","digest":"a".repeat(64)}),
            ),
        ] {
            let refused = manage(name, input).await;
            assert_eq!(refused["result"]["isError"], true, "{refused}");
            assert!(refused.to_string().contains("owner"), "{refused}");
        }
    }
    let refused = public_call(
        &s,
        &["read"],
        "install_plugin_package",
        json!({"manifest":{},"source":"return {}","modules":{}}),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    assert!(refused.to_string().contains("manage"));
}

#[tokio::test]
async fn expired_installation_authorization_cannot_publish_a_prepared_package() {
    use std::os::unix::fs::PermissionsExt;
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (run, client) = active_run(&s, &main).await;
    let started = root.path().join("worker-started");
    let resume = root.path().join("worker-resume");
    let wrapper = root.path().join("plugin-worker-gate");
    let quote =
        |path: &std::path::Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"));
    std::fs::write(&wrapper,format!("#!/bin/sh\n: > {}\ni=0\nwhile [ ! -f {} ] && [ $i -lt 500 ]; do sleep 0.01; i=$((i+1)); done\nexec {} \"$@\"\n",quote(&started),quote(&resume),quote(std::path::Path::new(env!("CARGO_BIN_EXE_cairn"))))).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    s.plugins.use_worker(wrapper);
    let task = tokio::spawn(async move {
        client
            .call(
                "install_plugin_package",
                json!({
                    "manifest": {
                        "id": "expired-upload",
                        "name": "Expired",
                        "version": "1",
                        "apiVersion": 2,
                        "capabilities": [],
                    },
                    "source": "return {}",
                    "modules": {},
                }),
            )
            .await
    });
    common::eventually(
        std::time::Duration::from_secs(5),
        std::time::Duration::from_millis(10),
        async || started.exists().then_some(()),
    )
    .await;
    s.store
        .change_run(
            run["chatId"].as_str().unwrap(),
            cairn_installation::runs::RunChanges::status(RunStatus::Succeeded),
        )
        .await
        .unwrap();
    std::fs::write(&resume, "").unwrap();
    let refused = task.await.unwrap();
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(!root.path().join("data/plugins/expired-upload").exists());
    assert!(
        s.store
            .read(|db| db.plugin_package("expired-upload"))
            .await
            .unwrap()
            .revision
            .is_none()
    );
}

#[tokio::test]
async fn quota_coding_agent_switch_has_equivalent_public_and_builtin_tools() {
    for internal in [false, true] {
        let root = TempDir::new().unwrap();
        let (s, client) = main_client(&root).await;
        let invoke = client.caller(internal, &["read", "manage", "run"]);
        let created = invoke("create_chat", json!({})).await;
        let chat_id = result(&created)["id"].as_str().unwrap();
        let message_id = uuid::Uuid::new_v4().to_string();
        let sent = invoke(
            "send_chat_message",
            json!({"chatId":chat_id,"message":{"id":message_id,"text":"Keep this request"}}),
        )
        .await;
        result(&sent);
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        s.store
            .change_run(
                chat_id,
                cairn_installation::runs::RunChanges {
                    account_wait_reason: Some(Some(
                        "Waiting for a Codex account with available usage.".into(),
                    )),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut account = serde_json::to_value(
            s.accounts
                .create(
                    &s,
                    cairn_installation::provider::Provider::Claude,
                    "Alternative",
                )
                .await
                .unwrap(),
        )
        .unwrap();
        account["state"] = "ready".into();
        s.store.save_account_fixture(account).await.unwrap();
        let options = invoke("get_chat_coding_agent_options", json!({"chatId":chat_id})).await;
        assert_eq!(
            result(&options)["choices"],
            json!([{"provider":"claude","label":"Claude Code"}])
        );
        let input = json!({"chatId":chat_id,"turnId":message_id,"requestId":uuid::Uuid::new_v4(),"provider":"claude"});
        let denied = public_call(&s, &["read"], "switch_chat_coding_agent", input.clone()).await;
        assert_eq!(denied["result"]["isError"], true);
        let switched = invoke("switch_chat_coding_agent", input.clone()).await;
        assert_eq!(result(&switched)["codingAgentSwitch"]["provider"], "claude");
        let retried = invoke("switch_chat_coding_agent", input).await;
        assert_eq!(result(&retried)["codingAgentSwitch"]["provider"], "claude");
        let stopped = invoke("stop_chat", json!({"chatId":chat_id})).await;
        result(&stopped);
        assert!(s.chat_detail(chat_id).await.unwrap()["codingAgentSwitch"].is_null());
    }
}

#[tokio::test]
async fn typed_account_management_has_tool_parity_without_human_sign_in_authority() {
    use cairn_installation::{
        accounts::{Account, AccountState},
        provider::Provider,
    };
    let root = TempDir::new().unwrap();
    let mut s = service(&root).await;
    common::reconfigure(&mut s, |config| {
        config.antigravity_bin = common::fixture("antigravity.mjs");
    })
    .await;
    let mut google = Account::new(Provider::Antigravity, "Google", AccountState::Ready);
    google.model_provider = Some("google".into());
    s.store.save_coding_account(&google).await.unwrap();
    s.vault
        .set(
            &format!("antigravity-account:{}", google.id),
            &json!({
                "kind": "google",
                "token": {
                    "token": {
                        "access_token": "fixture-google-quota-access",
                        "expiry": (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
                    },
                },
            }),
        )
        .await
        .unwrap();
    let refreshed = common::owner_api_route(&s, "POST", "/api/accounts/refresh", json!({}))
        .await
        .unwrap();
    assert_eq!(refreshed["kind"], "refreshed");
    common::eventually(
        std::time::Duration::from_secs(10),
        std::time::Duration::from_millis(30),
        async || {
            s.accounts
                .list(&s)
                .await
                .unwrap()
                .into_iter()
                .find(|account| account.id == google.id)
                .and_then(|account| account.antigravity_quota)
        },
    )
    .await;
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let agent_token = client.token();
    let owner_token = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let read_token = common::relay_fixture::grant(&s, &["read"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let mut account = Account::new(Provider::Codex, "Private", AccountState::Ready);
    account.identity = Some("synthetic-private-fingerprint".into());
    s.store.save_coding_account(&account).await.unwrap();
    for (rpc, (name, enabled, limit)) in McpEndpoint::both(&app, &owner_token, agent_token)
        .into_iter()
        .zip([
            ("Managed publicly", false, 2),
            ("Managed internally", true, 3),
        ])
    {
        let (status, response) = rpc.call("list_coding_agent_accounts", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let listed = result(&response);
        let accounts = listed["accounts"].as_array().unwrap();
        let codex = accounts
            .iter()
            .find(|item| item["id"] == account.id)
            .unwrap();
        assert!(codex.get("identity").is_none());
        let antigravity = accounts
            .iter()
            .find(|item| item["id"] == google.id)
            .unwrap();
        assert!(antigravity["usage"].is_null());
        assert_eq!(
            antigravity["antigravityQuota"]["windows"][0]["remainingPercent"].as_f64(),
            Some(75.0),
        );
        assert!(listed["signIn"].is_null());
        let current = s.accounts.account(&s, &account.id).await.unwrap();
        let (status, response) = rpc
            .call(
                "replace_coding_agent_account",
                json!({
                    "accountId": account.id,
                    "revision": current.revision,
                    "settings": { "name": name, "enabled": enabled, "maxConcurrentRuns": limit },
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(result(&response)["name"], name);
        let saved = s.accounts.account(&s, &account.id).await.unwrap();
        assert_eq!(saved.name, name);
        assert_eq!(saved.enabled, enabled);
        assert_eq!(saved.max_concurrent_runs, Some(limit));
        let (_, refused) = rpc.call("refresh_coding_agent_accounts", json!({})).await;
        assert_eq!(result(&refused)["kind"], "humanRequired");
        assert_eq!(result(&refused)["path"], "/connections");
        assert_eq!(s.accounts.account(&s, &account.id).await.unwrap(), saved);
        assert_eq!(
            s.accounts.account(&s, &google.id).await.unwrap().usage,
            google.usage,
        );
        let before = s.store.coding_accounts().await.unwrap().len();
        let (_, response) = rpc
            .call(
                "connect_coding_agent_account",
                json!({"provider":"codex","name":"Human flow"}),
            )
            .await;
        assert_eq!(result(&response)["kind"], "humanRequired");
        assert_eq!(s.store.coding_accounts().await.unwrap().len(), before);
        let (_, response) = rpc
            .call(
                "delete_coding_agent_account",
                json!({"accountId":account.id}),
            )
            .await;
        assert_eq!(result(&response)["kind"], "humanRequired");
        assert!(s.store.coding_account(&account.id).await.unwrap().is_some());
    }
    let current = s.accounts.account(&s, &account.id).await.unwrap();
    let (_,denied)=McpEndpoint::public(&app, &read_token).call("replace_coding_agent_account",json!({"accountId":account.id,"revision":current.revision,"settings":{"name":"Forbidden","enabled":true,"maxConcurrentRuns":1}})).await;
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(s.accounts.account(&s, &account.id).await.unwrap(), current);
    s.store
        .delete(&format!(
            "test-relay:{}",
            cairn_installation::auth::digest(&owner_token)
        ))
        .await
        .unwrap();
    let (_, revoked) = McpEndpoint::public(&app, &owner_token)
        .call("list_coding_agent_accounts", json!({}))
        .await;
    assert!(
        revoked.get("error").is_some() || revoked["result"]["isError"] == true,
        "{revoked}"
    );
}

#[tokio::test]
async fn model_catalogs_and_unsupported_account_capabilities_share_all_three_transports() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let opencode = root.path().join("opencode-fixture");
    std::os::unix::fs::symlink(common::fixture_path("opencode.mjs"), &opencode).unwrap();
    let antigravity = root.path().join("antigravity-fixture");
    std::os::unix::fs::symlink(common::fixture_path("antigravity.mjs"), &antigravity).unwrap();
    let s = Service::new(cairn_installation::config::Config {
        codex_bin: common::fixture("codex.mjs"),
        claude_bin: common::fixture("claude.mjs"),
        opencode_bin: opencode.to_string_lossy().into_owned(),
        antigravity_bin: antigravity.to_string_lossy().into_owned(),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let agent_token = client.token();
    let public = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let member =
        common::RelayContext::new(&common::relay_fixture::member_context(&s, "member").await);
    for provider in ["codex", "claude", "opencode", "acp"] {
        for (tool, path) in [
            ("list_models", format!("/api/{provider}/models")),
            (
                "list_coding_agent_account_providers",
                format!("/api/accounts/providers/{provider}"),
            ),
        ] {
            let (status, expected) = account_http(&app, &owner, "GET", &path, Value::Null).await;
            assert_eq!(status, StatusCode::OK, "{expected}");
            for rpc in McpEndpoint::both(&app, &public, agent_token) {
                let (_, response) = rpc.call(tool, json!({"provider":provider})).await;
                assert_eq!(result(&response), &expected, "{tool} {provider}");
            }
            if tool == "list_models" {
                let _: cairn_contracts::ModelCatalog =
                    serde_json::from_value(expected.clone()).unwrap();
                assert!(expected.get("source").is_none());
                if provider == "codex" {
                    assert_eq!(expected["connected"], false, "{expected}");
                }
            } else if provider == "acp" {
                let profiles = expected["providers"].as_array().unwrap();
                assert_eq!(
                    profiles
                        .iter()
                        .map(|p| p["id"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    [
                        "vibe-3.2.9",
                        "qualification-only-kiro-3.14.0",
                        "grok-1.0.122"
                    ]
                );
                assert!(
                    expected["providers"][0]["name"]
                        .as_str()
                        .unwrap()
                        .contains("SHA-256")
                );
                for rpc in McpEndpoint::both(&app, &public, agent_token) {
                    let (_, response) = rpc
                        .call(
                            "connect_coding_agent_account",
                            json!({
                                "provider":"acp",
                                "name":"Refused",
                                "modelProvider":expected["providers"][0]["id"],
                                "apiKey":"private-synthetic-acp",
                            }),
                        )
                        .await;
                    assert_eq!(result(&response)["kind"], "humanRequired");
                    assert!(!response.to_string().contains("private-synthetic-acp"));
                    let (_, sign_in) = rpc
                        .call(
                            "connect_coding_agent_account",
                            json!({
                                "provider": "acp",
                                "name": "Personal",
                                "modelProvider": "grok-1.0.122",
                            }),
                        )
                        .await;
                    assert_eq!(result(&sign_in)["kind"], "humanRequired");
                    assert!(s.accounts.sign_in().await.is_none());
                }
                assert!(!s.config.data_dir.join("acp-archives").exists());
            } else if provider != "opencode" {
                assert_eq!(expected["kind"], "unsupported");
                assert_eq!(expected["capability"], "apiKey");
            }
        }
    }
    let codex_home = s.config.home.join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    let host_auth = codex_home.join("auth.json");
    std::fs::write(
        &host_auth,
        br#"{"tokens":{"access_token":"synthetic-host-login"}}"#,
    )
    .unwrap();
    let (status, codex) =
        account_http(&app, &member, "GET", "/api/codex/models", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{codex}");
    assert_eq!(codex["connected"], true, "{codex}");
    assert!(!codex.to_string().contains("synthetic-host-login"));
    std::fs::remove_file(host_auth).unwrap();

    let (status, _) = account_http(&app, &member, "GET", "/api/accounts", Value::Null).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, unsupported) = account_http(
        &app,
        &owner,
        "POST",
        "/api/accounts",
        json!({"provider":"codex","name":"Invalid","apiKey":"synthetic-key"}),
    )
    .await;
    assert_eq!(unsupported["kind"], "unsupported");
    assert!(s.store.coding_accounts().await.unwrap().is_empty());
    let mut ids = Vec::new();
    for (model_provider, key) in [
        ("opencode", "synthetic-zen-key"),
        ("openai", "synthetic-openai-key"),
    ] {
        let (status, connected) = account_http(&app, &owner, "POST", "/api/accounts", json!({
            "provider":"opencode", "name":model_provider, "modelProvider":model_provider, "apiKey":key
        })).await;
        assert_eq!(status, StatusCode::OK, "{connected}");
        assert_eq!(connected["kind"], "connected");
        assert!(!connected.to_string().contains(key));
        ids.push(text(&connected["account"], "id").to_owned());
    }
    let (status, refreshed) =
        account_http(&app, &owner, "POST", "/api/accounts/refresh", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_eq!(refreshed["kind"], "refreshed");
    let (_, replaced) = account_http(
        &app,
        &owner,
        "POST",
        &format!("/api/accounts/{}/api-key", ids[0]),
        json!({"modelProvider":"opencode","apiKey":"synthetic-replacement-key"}),
    )
    .await;
    assert_eq!(replaced["kind"], "connected");
    assert!(!replaced.to_string().contains("synthetic-replacement-key"));
    let (_, unavailable) = account_http(
        &app,
        &owner,
        "POST",
        &format!("/api/accounts/{}/sign-in", ids[0]),
        json!({}),
    )
    .await;
    assert_eq!(unavailable["kind"], "unsupported");
    assert_eq!(unavailable["capability"], "signIn");
    ids.reverse();
    let (_, ordered) = account_http(
        &app,
        &owner,
        "POST",
        "/api/accounts/order",
        json!({"provider":"opencode","ids":ids}),
    )
    .await;
    assert_eq!(ordered["kind"], "ordered");
    for rpc in McpEndpoint::both(&app, &public, agent_token) {
        let (_, response) = rpc
            .call(
                "order_coding_agent_accounts",
                json!({"provider":"opencode","ids":ids}),
            )
            .await;
        assert_eq!(result(&response), &ordered);
        let (_, response) = rpc
            .call(
                "order_coding_agent_accounts",
                json!({"provider":"codex","ids":[]}),
            )
            .await;
        assert_eq!(result(&response)["kind"], "unsupported");
        assert_eq!(result(&response)["capability"], "order");
        let (status, expected) =
            account_http(&app, &owner, "GET", "/api/opencode/models", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{expected}");
        assert!(!expected["models"].as_array().unwrap().is_empty());
        assert_eq!(expected["connected"], true, "{expected}");
        let (_, response) = rpc
            .call("list_models", json!({"provider":"opencode"}))
            .await;
        assert_eq!(result(&response), &expected);

        // An agent without an account says so, for clients to point to Connections.
        let (status, unconnected) =
            account_http(&app, &owner, "GET", "/api/antigravity/models", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{unconnected}");
        assert_eq!(unconnected["connected"], false, "{unconnected}");
        let (_, response) = rpc
            .call("list_models", json!({"provider":"antigravity"}))
            .await;
        assert_eq!(result(&response), &unconnected);
    }

    // A changed pool invalidates cached inventory. Failure to launch discovery does not erase
    // the other enabled account, and callers can still select a pinned model.
    let mut paused = s.accounts.account(&s, &ids[0]).await.unwrap();
    paused.enabled = false;
    s.store.save_coding_account(&paused).await.unwrap();
    std::fs::remove_file(opencode).unwrap();
    let (status, stale) =
        account_http(&app, &member, "GET", "/api/opencode/models", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{stale}");
    assert_eq!(stale["connected"], true, "{stale}");
    assert_eq!(stale["stale"], true, "{stale}");
    assert!(!text(&stale, "error").is_empty(), "{stale}");

    let (status, available) = account_http(
        &app,
        &member,
        "GET",
        "/api/opencode/models?availabilityOnly=true",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{available}");
    assert_eq!(available["connected"], true, "{available}");
    assert_eq!(available["models"], json!([]), "{available}");
    assert_eq!(available["error"], "", "{available}");
    let (status, availability_route) = account_http(
        &app,
        &member,
        "GET",
        "/api/opencode/model-availability",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{availability_route}");
    assert_eq!(availability_route, available);

    let mut google = cairn_installation::accounts::Account::new(
        cairn_installation::provider::Provider::Antigravity,
        "Expired fixture login",
        cairn_installation::accounts::AccountState::Ready,
    );
    google.model_provider = Some("google".into());
    s.store.save_coding_account(&google).await.unwrap();
    s.vault
        .set(
            &format!("antigravity-account:{}", google.id),
            &json!({
                "kind": "google",
                "token": {
                    "token": {
                        "access_token": "synthetic-expired-google-token",
                        "expiry": "2000-01-01T00:00:00Z",
                    },
                },
            }),
        )
        .await
        .unwrap();
    let (status, reconnect) =
        account_http(&app, &member, "GET", "/api/antigravity/models", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{reconnect}");
    assert_eq!(reconnect["connected"], false, "{reconnect}");
    let (status, connections) =
        account_http(&app, &owner, "GET", "/api/accounts", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{connections}");
    let expired = connections["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["id"] == google.id)
        .unwrap();
    assert_eq!(expired["status"], "reconnect", "{expired}");
    assert!(text(expired, "error").contains("Reconnect this Antigravity Google account"));
    assert!(
        !reconnect
            .to_string()
            .contains("synthetic-expired-google-token")
    );

    for rpc in McpEndpoint::both(&app, &public, agent_token) {
        let (_, response) = rpc
            .call(
                "list_models",
                json!({
                    "provider": "opencode",
                    "availabilityOnly": true,
                }),
            )
            .await;
        assert_eq!(result(&response), &available);
        let (_, response) = rpc
            .call("list_models", json!({"provider":"opencode"}))
            .await;
        assert_eq!(result(&response), &stale);
        let (_, response) = rpc
            .call("list_models", json!({"provider":"antigravity"}))
            .await;
        assert_eq!(result(&response), &reconnect);
        let (_, invalid) = rpc.call("list_models", json!({"provider":"unknown"})).await;
        assert_eq!(invalid["result"]["isError"], true);
    }

    let (status, gemini) = account_http(
        &app,
        &owner,
        "POST",
        "/api/accounts",
        json!({
            "provider": "antigravity",
            "name": "Gemini fixture key",
            "modelProvider": "gemini",
            "apiKey": "synthetic-gemini-fixture-key",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{gemini}");
    assert_eq!(gemini["kind"], "connected", "{gemini}");
    let gemini_id = text(&gemini["account"], "id");
    std::fs::remove_file(antigravity).unwrap();

    // When Gemini inventory is temporarily unavailable, order must not turn a separate
    // expired login into an installation-wide reconnection requirement.
    let google_id = google.id.clone();
    for ordered_accounts in [[gemini_id, &google_id], [&google_id, gemini_id]] {
        google.mark_ready();
        s.store.save_coding_account(&google).await.unwrap();
        let (status, ordered) = account_http(
            &app,
            &owner,
            "POST",
            "/api/accounts/order",
            json!({
                "provider": "antigravity",
                "ids": ordered_accounts,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{ordered}");
        assert_eq!(ordered["kind"], "ordered", "{ordered}");

        let (status, mixed) =
            account_http(&app, &member, "GET", "/api/antigravity/models", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{mixed}");
        assert_eq!(mixed["connected"], true, "{mixed}");
        assert_eq!(mixed["stale"], true, "{mixed}");
        for rpc in McpEndpoint::both(&app, &public, agent_token) {
            let (_, response) = rpc
                .call("list_models", json!({"provider":"antigravity"}))
                .await;
            assert_eq!(result(&response), &mixed);
        }
    }

    // A vanished executable is transient even for an expired Google access token if
    // the refresh credential has not been rejected.
    let mut gemini = s.accounts.account(&s, gemini_id).await.unwrap();
    gemini.enabled = false;
    s.store.save_coding_account(&gemini).await.unwrap();
    google.mark_ready();
    s.store.save_coding_account(&google).await.unwrap();
    let google_secret = format!("antigravity-account:{}", google.id);
    let mut credentials = s.vault.get(&google_secret).await.unwrap().unwrap();
    credentials["token"]["token"]["refresh_token"] = "synthetic-google-refresh-token".into();
    s.vault.set(&google_secret, &credentials).await.unwrap();
    let (status, failed_renewal) =
        account_http(&app, &member, "GET", "/api/antigravity/models", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{failed_renewal}");
    assert_eq!(failed_renewal["connected"], true, "{failed_renewal}");
    assert_eq!(failed_renewal["stale"], true, "{failed_renewal}");
    s.accounts.refresh(&s, &google.id).await.unwrap();
    assert!(
        s.accounts
            .account(&s, &google.id)
            .await
            .unwrap()
            .is_active()
    );
    let (_, after_poll) =
        account_http(&app, &member, "GET", "/api/antigravity/models", Value::Null).await;
    assert_eq!(after_poll, failed_renewal);

    let temporary_accounts = s.config.data_dir.join("antigravity-accounts");
    std::fs::create_dir_all(&temporary_accounts).unwrap();
    std::fs::write(
        temporary_accounts.join(&google.id),
        b"fixture blocking staging",
    )
    .unwrap();
    s.accounts.refresh(&s, &google.id).await.unwrap();
    assert!(
        s.accounts
            .account(&s, &google.id)
            .await
            .unwrap()
            .is_active()
    );
}

#[tokio::test]
async fn agents_follow_owner_sign_in_without_challenge_or_mutation_authority() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir(root.path().join("home")).unwrap();
    let s = Service::new(cairn_installation::config::Config {
        codex_bin: common::fixture("codex.mjs"),
        claude_bin: common::fixture("claude.mjs"),
        opencode_bin: common::fixture("opencode.mjs"),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let main = enabled_main(&s).await;
    let (_, client) = active_run(&s, &main).await;
    let agent_token = client.token();
    let public = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let (status, started) = account_http(
        &app,
        &owner,
        "POST",
        "/api/accounts",
        json!({"provider":"claude","name":"Owner flow"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let id = text(&started["signIn"], "accountId");
    common::eventually(
        std::time::Duration::from_secs(10),
        std::time::Duration::from_millis(20),
        async || {
            s.accounts
                .sign_in()
                .await
                .filter(|sign_in| sign_in.accepts_code)
        },
    )
    .await;
    let before = s.accounts.account(&s, id).await.unwrap();
    for rpc in McpEndpoint::both(&app, &public, agent_token) {
        let (_, progress) = rpc
            .call("get_coding_agent_account_sign_in", json!({}))
            .await;
        let progress = result(&progress);
        assert_eq!(
            progress["signIn"],
            json!({"accountId":id,"provider":"claude","state":"pending","phase":"authorizing"})
        );
        let (status, http) =
            account_http(&app, &owner, "GET", "/api/accounts/sign-in", Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(progress, &http);
        for (name, input) in [
            (
                "connect_coding_agent_account",
                json!({"provider":"claude","name":"Forbidden"}),
            ),
            ("reconnect_coding_agent_account", json!({"accountId":id})),
            (
                "replace_coding_agent_account_key",
                json!({"accountId":id,"modelProvider":"openai","apiKey":"synthetic-key"}),
            ),
            (
                "submit_coding_agent_account_code",
                json!({"code":"fixture-code"}),
            ),
            ("cancel_coding_agent_account_sign_in", json!({})),
            ("delete_coding_agent_account", json!({"accountId":id})),
            ("refresh_coding_agent_accounts", json!({})),
        ] {
            let (_, response) = rpc.call(name, input).await;
            assert_eq!(result(&response)["kind"], "humanRequired", "{name}");
            assert_eq!(result(&response)["path"], "/connections");
        }
        assert_eq!(s.accounts.account(&s, id).await.unwrap(), before);
        assert!(s.accounts.sign_in().await.unwrap().accepts_code);
    }
    let (_, submitted) = account_http(
        &app,
        &owner,
        "POST",
        "/api/accounts/sign-in/code",
        json!({"code":"fixture-code"}),
    )
    .await;
    assert_eq!(submitted["kind"], "completed");
    common::eventually(
        std::time::Duration::from_secs(10),
        std::time::Duration::from_millis(20),
        async || {
            s.accounts
                .sign_in()
                .await
                .filter(|sign_in| sign_in.state == cairn_contracts::SignInState::Complete)
        },
    )
    .await;
    let (status, catalog) =
        account_http(&app, &owner, "GET", "/api/claude/models", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert!(!catalog["models"].as_array().unwrap().is_empty());
    assert!(catalog.get("source").is_none());
    for rpc in McpEndpoint::both(&app, &public, agent_token) {
        let (_, response) = rpc.call("list_models", json!({"provider":"claude"})).await;
        assert_eq!(result(&response), &catalog);
        let (_, response) = rpc
            .call("get_coding_agent_account_sign_in", json!({}))
            .await;
        assert_eq!(result(&response)["signIn"]["state"], "complete");
        assert!(result(&response)["signIn"].get("url").is_none());
        assert!(result(&response)["signIn"].get("code").is_none());
    }
    let (_, reconnect) = account_http(
        &app,
        &owner,
        "POST",
        &format!("/api/accounts/{id}/sign-in"),
        json!({}),
    )
    .await;
    assert_eq!(reconnect["kind"], "signIn");
    let (_, cancelled) =
        account_http(&app, &owner, "DELETE", "/api/accounts/sign-in", Value::Null).await;
    assert_eq!(cancelled["kind"], "completed");
    let (_, deleted) = account_http(
        &app,
        &owner,
        "DELETE",
        &format!("/api/accounts/{id}"),
        Value::Null,
    )
    .await;
    assert_eq!(deleted["kind"], "completed");
    assert!(s.store.coding_account(id).await.unwrap().is_none());
}

async fn active_side_question_chat(s: &Arc<Service>) -> String {
    let claude = s
        .agent_fixture(json!({ "name": "Claude", "provider": "claude" }), None)
        .await
        .unwrap();
    let (run, _) = active_run(s, &claude).await;
    let chat_id = run["chatId"].as_str().unwrap();
    s.side_questions_available(chat_id, true).await.unwrap();
    chat_id.to_owned()
}

#[tokio::test]
async fn eventless_side_question_stays_on_its_reply_after_item_id_reuse() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let chat_id = active_side_question_chat(&s).await;
    let item = |text: &str| {
        json!({
            "item": {
                "id": "reused",
                "type": "agent_message",
                "text": text,
            },
        })
    };
    s.store
        .event(
            &chat_id,
            &EventKind::ItemCompleted,
            "First",
            Some(item("First")),
        )
        .await
        .unwrap();
    let request = json!({
        "chatId": chat_id,
        "question": {
            "id": uuid::Uuid::new_v4(),
            "text": "Why?",
            "itemId": "reused",
        },
    });
    let asked = public_call(&s, &["run"], "ask_chat_side_question", request.clone()).await;
    let saved = result(&asked).clone();
    assert!(
        !saved["replyEventId"].as_str().unwrap().is_empty(),
        "{asked}"
    );
    s.store
        .event(&chat_id, &EventKind::TurnCompleted, "", None)
        .await
        .unwrap();
    s.store
        .event(
            &chat_id,
            &EventKind::ItemCompleted,
            "Second",
            Some(item("Second")),
        )
        .await
        .unwrap();
    let retry = client.call("ask_chat_side_question", request).await;
    assert_eq!(result(&retry)["id"], saved["id"], "{retry}");
    assert_eq!(
        result(&retry)["replyEventId"],
        saved["replyEventId"],
        "{retry}"
    );
}

#[tokio::test]
async fn oversized_numeric_reply_identities_are_refused_on_http_and_both_tools() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let chat_id = active_side_question_chat(&s).await;
    s.store
        .event(
            &chat_id,
            &EventKind::ItemCompleted,
            "First",
            Some(json!({
                "item": {
                    "id": "reply-1",
                    "type": "agent_message",
                    "text": "First",
                },
            })),
        )
        .await
        .unwrap();
    let valid = public_call(
        &s,
        &["run"],
        "ask_chat_side_question",
        json!({
            "chatId": chat_id,
            "question": {
                "id": uuid::Uuid::new_v4(),
                "text": "Why?",
                "itemId": "reply-1",
            },
        }),
    )
    .await;
    let event_id = result(&valid)["replyEventId"].as_str().unwrap();
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    for padded in [
        format!("{event_id:0>17}"),
        format!("{}{event_id}", "0".repeat(300_000)),
    ] {
        let question = || {
            json!({
                "id": uuid::Uuid::new_v4(),
                "text": "Why?",
                "itemId": "reply-1",
                "replyEventId": padded,
            })
        };
        // The short overlength case reaches validation within the HTTP body cap.
        // The public MCP also admits the larger request at its transport boundary.
        if padded.len() == 17 {
            let request = owner
                .authorize(common::request(
                    "POST",
                    &format!("/api/chats/{chat_id}/side-questions"),
                ))
                .body(Body::from(question().to_string()))
                .unwrap();
            let response = common::send(&app, request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert!(
                common::read_json(response)
                    .await
                    .to_string()
                    .contains("too long")
            );
        }
        for response in [
            public_call(
                &s,
                &["run"],
                "ask_chat_side_question",
                json!({ "chatId": chat_id, "question": question() }),
            )
            .await,
            client
                .call(
                    "ask_chat_side_question",
                    json!({ "chatId": chat_id, "question": question() }),
                )
                .await,
        ] {
            assert_eq!(response["result"]["isError"], true);
            assert!(response.to_string().contains("too long"));
        }
    }
    let listed = public_call(
        &s,
        &["read"],
        "list_chat_side_questions",
        json!({ "chatId": chat_id }),
    )
    .await;
    assert_eq!(
        result(&listed)["sideQuestions"].as_array().unwrap().len(),
        1
    );
}

#[tokio::test]
async fn pruned_side_question_ids_cannot_be_replayed_or_reused() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let chat_id = active_side_question_chat(&s).await;
    let old_id = uuid::Uuid::new_v4().to_string();
    for index in 0..31 {
        let question_id = if index == 0 {
            old_id.clone()
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        s.store
            .set(
                &format!("chat-side-question:{chat_id}:{question_id}"),
                json!({
                    "id": question_id, "chatId": chat_id, "text": "Old question",
                    "quote": "", "itemId": "", "replyEventId": "", "provider": "claude",
                    "status": "answered", "answer": "Done", "error": null,
                    "createdAt": index, "settledAt": index + 1,
                }),
                None,
            )
            .await
            .unwrap();
    }
    let fresh = client
        .call(
            "ask_chat_side_question",
            json!({
                "chatId": chat_id, "question": { "id": uuid::Uuid::new_v4(), "text": "Fresh" },
            }),
        )
        .await;
    assert_ne!(fresh["result"]["isError"], true, "{fresh}");
    for text in ["Old question", "Changed question"] {
        let retry = client
            .call(
                "ask_chat_side_question",
                json!({
                    "chatId": chat_id, "question": { "id": old_id, "text": text },
                }),
            )
            .await;
        assert_eq!(retry["result"]["isError"], true, "{retry}");
        assert!(retry.to_string().contains("no longer retained"), "{retry}");
    }
}

#[tokio::test]
async fn automatic_compaction_closes_side_questions_on_http_and_both_mcp_surfaces() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let chat_id = active_side_question_chat(&s).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);

    for compacting in [true, false] {
        s.store
            .update_run_boundary(&chat_id, json!({ "sideQuestionsCompacting": compacting }))
            .await
            .unwrap();
        let read = owner
            .authorize(common::request("GET", &format!("/api/chats/{chat_id}")))
            .body(Body::empty())
            .unwrap();
        let response = common::send(&app, read).await;
        assert_eq!(response.status(), StatusCode::OK);
        let view = common::read_json(response).await;
        assert_eq!(view["canAskSideQuestion"], !compacting, "{view}");
        for response in [
            client
                .call("list_chat_side_questions", json!({ "chatId": chat_id }))
                .await,
            public_call(
                &s,
                &["read"],
                "list_chat_side_questions",
                json!({ "chatId": chat_id }),
            )
            .await,
        ] {
            assert_eq!(
                result(&response)["canAskSideQuestion"],
                !compacting,
                "{response}"
            );
            if compacting {
                assert_eq!(result(&response)["sideQuestionUnavailable"], "compacting");
            }
        }
        for response in [
            client.call("list_chats", json!({})).await,
            public_call(&s, &["read"], "list_chats", json!({})).await,
        ] {
            let view = result(&response)["chats"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == chat_id)
                .unwrap();
            assert_eq!(view["canAskSideQuestion"], !compacting, "{view}");
        }
        let body = || json!({ "id": uuid::Uuid::new_v4(), "text": "Why this order?" });
        let write = owner
            .authorize(common::request(
                "POST",
                &format!("/api/chats/{chat_id}/side-questions"),
            ))
            .body(Body::from(body().to_string()))
            .unwrap();
        let response = common::send(&app, write).await;
        assert_eq!(
            response.status(),
            if compacting {
                StatusCode::CONFLICT
            } else {
                StatusCode::OK
            }
        );
        for response in [
            client
                .call(
                    "ask_chat_side_question",
                    json!({ "chatId": chat_id, "question": body() }),
                )
                .await,
            public_call(
                &s,
                &["run"],
                "ask_chat_side_question",
                json!({ "chatId": chat_id, "question": body() }),
            )
            .await,
        ] {
            assert_eq!(
                response["result"]["isError"] == true,
                compacting,
                "{response}"
            );
            if compacting {
                assert!(response.to_string().contains("compacting"), "{response}");
            }
        }
    }
}

#[tokio::test]
async fn side_questions_are_asked_withdrawn_and_answered_beside_the_running_reply() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let main = enabled_main(&s).await;
    let (codex, client) = active_run(&s, &main).await;
    let claude = s
        .agent_fixture(json!({ "name": "Claude", "provider": "claude" }), None)
        .await
        .unwrap();
    let (target, _) = active_run(&s, &claude).await;
    let run_id = target["chatId"].as_str().unwrap().to_owned();
    let chat_id = run_id.clone();
    s.store.event(
        &run_id,
        &cairn_contracts::EventKind::ItemCompleted,
        "First the migration",
        Some(json!({ "type": "item.completed", "item": { "id": "reply-1", "type": "agent_message", "text": "First the migration" } })),
    ).await.unwrap();
    let ask = |text: &str| {
        json!({
            "chatId": chat_id,
            "question": { "id": uuid::Uuid::new_v4(), "text": text, "quote": "First the migration", "itemId": "reply-1" },
        })
    };

    // Until the running reply's adapter announces it, side questions wait for it.
    let early = client.call("ask_chat_side_question", ask("Why?")).await;
    assert_eq!(early["result"]["isError"], true, "{early}");
    assert!(
        early.to_string().contains("not offered side questions"),
        "{early}"
    );
    let listed = client
        .call("list_chat_side_questions", json!({ "chatId": chat_id }))
        .await;
    assert_eq!(result(&listed)["canAskSideQuestion"], false);
    let summary = client.call("get_chat", json!({ "chatId": chat_id })).await;
    let reason = &result(&summary)["chat"]["sideQuestionReason"];
    assert!(
        reason
            .as_str()
            .unwrap()
            .contains("not offered side questions"),
        "{summary}"
    );
    assert_eq!(
        result(&summary)["chat"]["sideQuestionUnavailable"],
        "not-offered"
    );

    // A Claude Code release not qualified for side questions says so.
    s.side_questions_available(&run_id, false).await.unwrap();
    let old_release = client.call("ask_chat_side_question", ask("Why?")).await;
    assert!(
        old_release
            .to_string()
            .contains("they need a stable release, 2.1.308 or later"),
        "{old_release}"
    );
    let listed = client
        .call("list_chat_side_questions", json!({ "chatId": chat_id }))
        .await;
    assert_eq!(result(&listed)["sideQuestionUnavailable"], "claude-release");

    s.side_questions_available(&run_id, true).await.unwrap();
    let unknown = client.call("ask_chat_side_question",
        json!({
            "chatId": chat_id,
            "question": { "id": uuid::Uuid::new_v4(), "text": "Why?", "itemId": "missing-reply" },
        }),
    )
    .await;
    assert_eq!(unknown["result"]["isError"], true, "{unknown}");
    assert!(unknown.to_string().contains("Reply not found"), "{unknown}");
    // Conversation lists report the same availability as the conversation itself.
    let chats = client.call("list_chats", json!({})).await;
    let listed = result(&chats)["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|listed| listed["id"] == chat_id.as_str())
        .unwrap()
        .clone();
    assert_eq!(listed["canAskSideQuestion"], true, "{listed}");
    let first = ask("Why this order?");
    let asked = client.call("ask_chat_side_question", first.clone()).await;
    assert_eq!(result(&asked)["status"], "pending");
    assert_eq!(result(&asked)["chatId"], chat_id.as_str());
    assert_eq!(result(&asked)["provider"], "claude");
    assert!(!result(&asked)["replyEventId"].as_str().unwrap().is_empty());
    let repeated = client.call("ask_chat_side_question", first.clone()).await;
    assert_eq!(result(&asked), result(&repeated));
    let mut reused = first.clone();
    reused["question"]["text"] = "Another question".into();
    let reused = client.call("ask_chat_side_question", reused).await;
    assert_eq!(reused["result"]["isError"], true);
    assert!(reused.to_string().contains("already been used"), "{reused}");

    // The public MCP needs the run scope to ask, and reads with the read scope.
    let denied = public_call(&s, &["read"], "ask_chat_side_question", ask("Denied?")).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let second = public_call(
        &s,
        &["run"],
        "ask_chat_side_question",
        ask("And the tests?"),
    )
    .await;
    let second_id = result(&second)["id"].as_str().unwrap().to_owned();
    assert!(!result(&second)["replyEventId"].as_str().unwrap().is_empty());
    let public = public_call(
        &s,
        &["read"],
        "list_chat_side_questions",
        json!({ "chatId": chat_id }),
    )
    .await;
    assert_eq!(
        result(&public)["sideQuestions"].as_array().unwrap().len(),
        2
    );

    // The running reply reads both from its inbox, apart from steering messages.
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let inbox_path = s
        .config
        .data_dir
        .join("runs")
        .join(&run_id)
        .join("chat-input/messages.json");
    let inbox: Value = serde_json::from_slice(&std::fs::read(&inbox_path).unwrap()).unwrap();
    let delivered = inbox.as_array().unwrap();
    assert_eq!(delivered.len(), 2, "{inbox}");
    assert!(
        delivered
            .iter()
            .all(|entry| entry["sideQuestion"].is_object() && entry["text"].is_null())
    );
    assert_eq!(
        delivered[0]["sideQuestion"]["text"],
        "About this passage of your reply:\n> First the migration\n\nWhy this order?"
    );

    let withdrawn = client
        .call(
            "cancel_chat_side_question",
            json!({ "chatId": chat_id, "sideQuestionId": second_id }),
        )
        .await;
    assert_eq!(result(&withdrawn)["status"], "cancelled");
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let inbox = std::fs::read_to_string(&inbox_path).unwrap();
    assert!(inbox.contains(&format!("withdraw-side-question:{second_id}")));

    let first_id = first["question"]["id"].as_str().unwrap();
    s.side_question_settle(
        &run_id,
        &json!({ "type": "chat.side.answered", "sideQuestionId": first_id, "text": "The migration must exist first." }),
    )
    .await
    .unwrap();
    // A late answer to a withdrawn question changes nothing.
    s.side_question_settle(
        &run_id,
        &json!({ "type": "chat.side.answered", "sideQuestionId": second_id, "text": "Too late." }),
    )
    .await
    .unwrap();
    let listed = client
        .call("list_chat_side_questions", json!({ "chatId": chat_id }))
        .await;
    let questions = result(&listed)["sideQuestions"].as_array().unwrap();
    assert_eq!(questions[0]["status"], "answered");
    assert_eq!(questions[0]["answer"], "The migration must exist first.");
    assert_eq!(questions[1]["status"], "cancelled");
    assert!(questions[1]["answer"].is_null());
    assert_eq!(result(&listed)["canAskSideQuestion"], true);

    // A run handed back to its queue has no adapter answering until it announces again.
    s.store
        .change_run(
            &run_id,
            cairn_installation::runs::RunChanges::status(RunStatus::Queued),
        )
        .await
        .unwrap();
    let requeued = client.call("ask_chat_side_question", ask("Queued?")).await;
    assert_eq!(requeued["result"]["isError"], true, "{requeued}");
    s.store
        .change_run(
            &run_id,
            cairn_installation::runs::RunChanges::status(RunStatus::Running),
        )
        .await
        .unwrap();

    // A reply that is stopping, or switching coding agent, takes no new one.
    s.store
        .change_run(
            &run_id,
            cairn_installation::runs::RunChanges::cancel_requested_at(Some(1)),
        )
        .await
        .unwrap();
    let stopping = client
        .call("ask_chat_side_question", ask("Stopping?"))
        .await;
    assert!(stopping.to_string().contains("is stopping"), "{stopping}");
    s.store
        .change_run(
            &run_id,
            cairn_installation::runs::RunChanges::cancel_requested_at(None),
        )
        .await
        .unwrap();

    // Side questions never join the queue or the conversation.
    let detail = client.call("get_chat", json!({ "chatId": chat_id })).await;
    assert_eq!(result(&detail)["messages"], json!([]));
    assert_eq!(result(&detail)["chat"]["pendingSideQuestions"], 0);

    // The next turn of the same run never answers a question about the previous one.
    let earlier = client
        .call("ask_chat_side_question", ask("Earlier turn?"))
        .await;
    let earlier_id = result(&earlier)["id"].clone();
    s.store
        .update_run_boundary(
            &run_id,
            json!({ "chatExecution": { "messageId": "next-turn" } }),
        )
        .await
        .unwrap();
    // Nor does an answer that arrives once the turn moved on.
    s.side_question_settle(
        &run_id,
        &json!({ "type": "chat.side.answered", "sideQuestionId": earlier_id, "text": "Late." }),
    )
    .await
    .unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let inbox = std::fs::read_to_string(&inbox_path).unwrap();
    assert!(!inbox.contains(earlier_id.as_str().unwrap()), "{inbox}");
    let listed = client
        .call("list_chat_side_questions", json!({ "chatId": chat_id }))
        .await;
    let earlier = result(&listed)["sideQuestions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|question| question["id"] == earlier_id)
        .unwrap()
        .clone();
    assert_eq!(earlier["status"], "failed", "{earlier}");

    // Asking and withdrawing again cannot grow a reply's side questions without bound.
    for index in 0..10 {
        let asked = client
            .call("ask_chat_side_question", ask(&format!("Again {index}?")))
            .await;
        let id = result(&asked)["id"].as_str().unwrap();
        let withdrawn = client
            .call(
                "cancel_chat_side_question",
                json!({ "chatId": chat_id, "sideQuestionId": id }),
            )
            .await;
        assert_eq!(result(&withdrawn)["id"], id);
        assert_eq!(result(&withdrawn)["status"], "cancelled", "{withdrawn}");
    }
    let refused = client
        .call("ask_chat_side_question", ask("One more?"))
        .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused.to_string().contains("as many open side questions"),
        "{refused}"
    );
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let inbox: Value = serde_json::from_slice(&std::fs::read(&inbox_path).unwrap()).unwrap();
    assert_eq!(inbox.as_array().unwrap().len(), 10, "{inbox}");
    // The next turn starts with none of them.
    s.store
        .update_run_boundary(
            &run_id,
            json!({ "chatExecution": { "messageId": "third-turn" } }),
        )
        .await
        .unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let inbox: Value = serde_json::from_slice(&std::fs::read(&inbox_path).unwrap()).unwrap();
    assert_eq!(inbox, json!([]), "{inbox}");

    // A question about a whole reply carries the start of that reply to the agent.
    s.store
        .event(
            &run_id,
            &cairn_contracts::EventKind::ItemCompleted,
            "I traced the boundaries first.",
            Some(json!({
                "type": "item.completed",
                "item": { "id": "reply-7", "type": "agent_message", "text": "I traced the boundaries first." },
            })),
        )
        .await
        .unwrap();
    let whole = client.call("ask_chat_side_question",
        json!({
            "chatId": chat_id,
            "question": { "id": uuid::Uuid::new_v4(), "text": "Which boundaries?", "itemId": "reply-7" },
        }),
    )
    .await;
    assert_eq!(result(&whole)["status"], "pending", "{whole}");
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let inbox: Value = serde_json::from_slice(&std::fs::read(&inbox_path).unwrap()).unwrap();
    assert_eq!(
        inbox[0]["sideQuestion"]["text"],
        "About this reply of yours:\n> I traced the boundaries first.\n\nWhich boundaries?",
        "{inbox}"
    );

    // Once the reply ends, a question it never answered says so.
    let third = client
        .call("ask_chat_side_question", ask("Last one?"))
        .await;
    let third_id = result(&third)["id"].clone();
    s.store
        .change_run(
            &run_id,
            cairn_installation::runs::RunChanges::status(RunStatus::Succeeded),
        )
        .await
        .unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let listed = client
        .call("list_chat_side_questions", json!({ "chatId": chat_id }))
        .await;
    let expired = result(&listed)["sideQuestions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|question| question["id"] == third_id)
        .unwrap()
        .clone();
    assert_eq!(expired["status"], "failed");
    // Withdrawing it then changes nothing: it was not answered.
    let withdrawn = client
        .call(
            "cancel_chat_side_question",
            json!({ "chatId": chat_id, "sideQuestionId": third_id }),
        )
        .await;
    assert_eq!(result(&withdrawn)["status"], "failed", "{withdrawn}");
    assert!(
        expired["error"]
            .as_str()
            .unwrap()
            .contains("stopped before")
    );
    assert_eq!(result(&listed)["canAskSideQuestion"], false);
    let late = client.call("ask_chat_side_question", ask("Now?")).await;
    assert_eq!(late["result"]["isError"], true);

    // A Codex release before `thread/sample` declines them, and the reason names Codex.
    let codex_id = codex["chatId"].as_str().unwrap();
    s.side_questions_available(codex_id, false).await.unwrap();
    let codex_chat_id = codex_id;
    let refused = client
        .call(
            "ask_chat_side_question",
            json!({
                "chatId": codex_chat_id,
                "question": { "id": uuid::Uuid::new_v4(), "text": "Why?" },
            }),
        )
        .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        refused
            .to_string()
            .contains("This Codex release cannot answer"),
        "{refused}"
    );
    let listed = client
        .call(
            "list_chat_side_questions",
            json!({ "chatId": codex_chat_id }),
        )
        .await;
    assert_eq!(result(&listed)["canAskSideQuestion"], false);
    assert!(
        result(&listed)["sideQuestionReason"]
            .as_str()
            .unwrap()
            .contains("Codex")
    );
    // A Codex release that announced them takes one.
    s.side_questions_available(codex_id, true).await.unwrap();
    let asked = client
        .call(
            "ask_chat_side_question",
            json!({
                "chatId": codex_chat_id,
                "question": { "id": uuid::Uuid::new_v4(), "text": "Why?" },
            }),
        )
        .await;
    assert_eq!(result(&asked)["status"], "pending", "{asked}");

    // A deleted conversation fails the side questions its stopped turn left.
    let (deleted_run, _) = active_run(&s, &claude).await;
    let deleted_run_id = deleted_run["chatId"].as_str().unwrap().to_owned();
    let deleted_id = deleted_run_id.as_str();
    s.side_questions_available(&deleted_run_id, true)
        .await
        .unwrap();
    let left = client
        .call(
            "ask_chat_side_question",
            json!({
                "chatId": deleted_id,
                "question": { "id": uuid::Uuid::new_v4(), "text": "Still there?" },
            }),
        )
        .await;
    assert_eq!(result(&left)["status"], "pending", "{left}");
    s.store
        .change_run(
            &deleted_run_id,
            cairn_installation::runs::RunChanges::status(RunStatus::Cancelled),
        )
        .await
        .unwrap();
    s.chat_delete(deleted_id, true).await.unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let stored = s
        .store
        .keys(&format!("chat-side-question:{deleted_id}:"))
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0].1["status"], "failed", "{stored:?}");
}

/// Settings, overview and audit read the same on HTTP and both tools.
/// Removed S3 settings cannot be read, written or probed on any surface.
#[tokio::test]
async fn installation_settings_and_audit_match_and_s3_settings_are_removed_on_every_surface() {
    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    std::fs::write(
        s.config.data_dir.join("storage-s3.json"),
        json!({
            "bucket": "cairn-disks", "endpoint": "https://s3.example.test", "region": "eu-west-3",
            "accessKeyId": "fixture-access-key", "secretAccessKey": "fixture-secret-key",
        })
        .to_string(),
    )
    .unwrap();
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let member = common::RelayContext::new(
        &common::relay_fixture::member_context(&s, "fixture-member").await,
    );
    let public = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let http = async |who: &common::RelayContext, method: &str, path: &str, body: Value| {
        account_http(&app, who, method, path, body).await
    };
    let public_call = async |name: &str, args: Value| {
        let request = common::request("POST", "/mcp")
            .header("authorization", format!("Bearer {public}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": common::mcp_arguments(name, &args),
                })
                .to_string(),
            ))
            .unwrap();
        common::read_json(common::send(&app, request).await).await
    };
    let (status, _) = http(
        &owner,
        "PUT",
        "/api/settings/conversations",
        json!({ "inactivityDays": 9 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for (name, path) in [
        ("get_installation_settings", "/api/settings"),
        ("get_node_runtime_settings", "/api/nodes/settings"),
        ("get_installation_overview", "/api/overview"),
        ("list_audit", "/api/audit"),
    ] {
        let (status, expected) = http(&owner, "GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{path}: {expected}");
        let tool = client.call(name, json!({})).await;
        assert_eq!(result(&tool), &expected, "{name}");
        let tool = public_call(name, json!({})).await;
        assert_eq!(result(&tool), &expected, "{name}");
        for response in [expected.to_string(), tool.to_string()] {
            assert!(
                !response.contains("fixture-access-key")
                    && !response.contains("fixture-secret-key")
            );
        }
        let (status, _) = http(&member, "GET", path, Value::Null).await;
        let member_allowed = path == "/api/overview";
        assert_eq!(status.is_success(), member_allowed, "{path}");
    }
    let (_, audit) = http(&owner, "GET", "/api/audit", Value::Null).await;
    let latest = &audit["entries"][0];
    assert_eq!(latest["action"], "conversation.retention.updated");
    assert_eq!(
        latest["detail"],
        json!({ "inactivityDays": 9, "nativeReserveGiB": 64 }).to_string()
    );
    for internal in [false, true] {
        let settings = json!({
            "disconnectTimeoutSeconds": if internal { 40 } else { 30 },
            "shutdownTimeoutSeconds": 90,
        });
        let updated = if internal {
            client
                .call("save_node_runtime_settings", settings.clone())
                .await
        } else {
            public_call("save_node_runtime_settings", settings.clone()).await
        };
        assert_eq!(result(&updated), &settings);
        assert_eq!(
            http(&owner, "GET", "/api/nodes/settings", Value::Null)
                .await
                .1,
            settings
        );
        for field in [
            "intervalSeconds",
            "budgetMiB",
            "maxCapacityWaitSeconds",
            "s3Configured",
        ] {
            let mut invalid = settings.clone();
            invalid[field] = 60.into();
            let refused = if internal {
                client.call("save_node_runtime_settings", invalid).await
            } else {
                public_call("save_node_runtime_settings", invalid).await
            };
            assert_eq!(refused["result"]["isError"], true, "{field}: {refused}");
            assert_eq!(
                http(&owner, "GET", "/api/nodes/settings", Value::Null)
                    .await
                    .1,
                settings
            );
        }
    }

    let readonly = common::relay_fixture::grant(&s, &["read"]).await;
    let (_, denied) = McpEndpoint::public(&app, &readonly)
        .call(
            "save_node_runtime_settings",
            json!({ "disconnectTimeoutSeconds": 60, "shutdownTimeoutSeconds": 300 }),
        )
        .await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    assert!(
        denied["result"]["_meta"]["mcp/www_authenticate"]
            .as_str()
            .unwrap()
            .contains("manage")
    );
    assert_eq!(
        http(&member, "PUT", "/api/nodes/settings", json!({}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let saved = std::fs::read(s.config.data_dir.join("storage-s3.json")).unwrap();
    for (name, method, path) in [
        ("get_storage_settings", "GET", "/api/settings/storage"),
        ("save_storage_settings", "PUT", "/api/settings/storage"),
        ("check_storage", "POST", "/api/settings/storage/check"),
    ] {
        let arguments = json!({
            "bucket": "other-disks",
            "endpoint": "https://s3.other.test",
            "region": "eu-west-3",
            "accessKeyId": "fixture-replacement-key",
            "secretAccessKey": "fixture-replacement-secret",
        });
        let (status, body) = http(&owner, method, path, arguments.clone()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(!body.to_string().contains("fixture-secret-key"));
        let (status, _) = http(&member, method, path, arguments.clone()).await;
        assert!(status.is_client_error(), "{path}: {status}");

        for response in [
            client.call(name, arguments.clone()).await,
            public_call(name, arguments).await,
        ] {
            assert_eq!(response["result"]["isError"], true, "{response}");
            assert!(
                response.to_string().contains("Unknown operation"),
                "{response}"
            );
            assert!(!response.to_string().contains("fixture-secret-key"));
        }
    }
    assert_eq!(
        std::fs::read(s.config.data_dir.join("storage-s3.json")).unwrap(),
        saved,
        "Removed settings must preserve the operator's existing storage configuration"
    );
}

#[tokio::test]
async fn claude_aliases_use_the_new_models_efforts_across_all_transports() {
    use cairn_installation::{accounts, claude, config::now};

    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let public = common::relay_fixture::grant(&s, &["read"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);

    // Claude Code 2.1.355 aliases and levels from initialize, shared with web and Android.
    let corpus: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/model-contracts.json"
    ))
    .unwrap();
    let mut catalog = corpus["catalogs"][4].clone();
    catalog["checkedAt"] = now().into();
    catalog["source"] = "fixture".into();
    s.store.set(claude::CATALOG, catalog, None).await.unwrap();

    // Neither the global nor the per-model preference for 5.5 applies to 5.6.
    let cache = accounts::claude::account_home(&s.config, "fixture").join("cache/model-catalog");
    std::fs::create_dir_all(&cache).unwrap();
    let metadata = json!({
        "fetchedAt": now(),
        "catalog": {
            "state": {
                "model": "claude-opus-5-5",
                "thinking": { "effort": "high" },
                "thinking_by_model": [
                    { "id": "claude-sonnet-5-5", "thinking": { "effort": "max" } }
                ]
            },
            "config": {
                "models": [
                    { "id": "claude-opus-5-6", "runtime": { "default_effort": "medium" } },
                    { "id": "claude-sonnet-5-6", "runtime": { "default_effort": "medium" } }
                ]
            }
        }
    });
    std::fs::write(cache.join("fixture.json"), metadata.to_string()).unwrap();

    let (status, http) = account_http(&app, &owner, "GET", "/api/claude/models", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    for alias in ["opus", "sonnet"] {
        let row = http["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["model"] == alias)
            .unwrap();
        assert_eq!(row["resolvedModel"], format!("claude-{alias}-5-6"));
        assert_eq!(row["defaultReasoningEffort"], "medium");
        let levels: Vec<_> = row["supportedReasoningEfforts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|option| text(option, "reasoningEffort"))
            .collect();
        assert_eq!(levels, ["low", "medium", "high", "xhigh", "max"]);
    }

    for rpc in McpEndpoint::both(&app, &public, client.token()) {
        let (_, response) = rpc
            .call("list_models", json!({ "provider": "claude" }))
            .await;
        assert_eq!(result(&response), &http);
    }
}

#[tokio::test]
async fn acp_owner_approval_and_instance_selection_across_transports() {
    use sha2::{Digest, Sha256};

    let root = TempDir::new().unwrap();
    let (s, client) = main_client(&root).await;
    let public = common::relay_fixture::grant(&s, &["read", "manage"]).await;
    let app = common::relay_fixture::router(s.clone()).await.unwrap();
    let owner = common::RelayContext::new(&common::relay_fixture::context(&s).await);
    let member =
        common::RelayContext::new(&common::relay_fixture::member_context(&s, "member").await);
    let program = root.path().join("owner-program");
    let bytes = b"#!/bin/false\n";
    std::fs::write(&program, bytes).unwrap();
    let policy = json!({
        "allow": [],
        "local": [{
            "name": "internal",
            "version": "1",
            "license": "MIT",
            "program": program,
            "sha256": format!("{:x}", Sha256::digest(bytes)),
            "args": ["--literal"],
            "env": {},
            "keyEnv": "ACP_KEY",
            "models": ["approved"],
        }],
    });
    std::fs::write(
        s.config.data_dir.join("acp-policy.json"),
        policy.to_string(),
    )
    .unwrap();
    let (_, profiles) = account_http(
        &app,
        &owner,
        "GET",
        "/api/accounts/providers/acp",
        Value::Null,
    )
    .await;
    assert!(!profiles.to_string().contains("--literal"));
    let connection = json!({
        "provider": "acp",
        "name": "Internal",
        "modelProvider": profiles["providers"][0]["id"],
        "apiKey": "synthetic-approval-key",
    });
    let (status, _) =
        account_http(&app, &member, "POST", "/api/accounts", connection.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, saved) = account_http(&app, &owner, "POST", "/api/accounts", connection).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let instance = saved["account"]["id"].as_str().unwrap();
    let (_, models) = account_http(&app, &owner, "GET", "/api/acp/models", Value::Null).await;
    assert_eq!(models["models"][0]["model"], format!("{instance}/approved"));
    for status in ["running", "succeeded"] {
        let chat = cairn_installation::config::id();
        let mut run = json!({
            "chatId": chat,
            "status": status,
            "snapshot": {"agent": {
                "id": MAIN_AGENT_ID,
                "provider": "acp",
                "model": models["models"][0]["model"],
                "access": {"backend": "firecracker", "sandbox": "yolo"},
            }},
        });
        add_conversation_run_fixture(&s.store, &mut run).await;
        let question = hex_digest(&chat);
        s.question_receive(
            &chat,
            json!({
                "id": question,
                "blocking": status == "succeeded",
                "fields": [{"id": "scope", "title": "Which scope?"}],
            }),
        )
        .await
        .unwrap();
        let answer = cairn_installation::config::id();
        s.question_answer(
            &chat,
            &question,
            json!({
                "id": answer,
                "answers": {"scope": {"comment": "Continue"}},
            }),
        )
        .await
        .unwrap();
        let message = s
            .store
            .read(move |db| db.conversation_message(&chat, &answer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.mode, cairn_contracts::MessageMode::Queue);
        assert_eq!(message.question_id.as_deref(), Some(question.as_str()));
    }

    for rpc in McpEndpoint::both(&app, &public, client.token()) {
        let (_, catalog) = rpc.call("list_models", json!({"provider":"acp"})).await;
        assert_eq!(result(&catalog), &models);
        assert!(!catalog.to_string().contains("synthetic-approval-key"));
        let mut agent = json!({
            "name": "ACP reviewer",
            "provider": "acp",
            "model": format!("{instance}/unknown"),
            "reasoning": "",
            "access": { "backend": "firecracker", "sandbox": "yolo" },
        });
        let (_, refused) = rpc.call("save_agent", create_profile(agent.clone())).await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(
            refused.to_string().contains("ACP instance and model"),
            "{refused}"
        );
        agent["model"] = models["models"][0]["model"].clone();
        let (_, response) = rpc.call("save_agent", create_profile(agent.clone())).await;
        assert_eq!(result(&response)["model"], agent["model"]);

        let path = s.config.data_dir.join("acp-policy.json");
        std::fs::write(&path, br#"{"allow":[]}"#).unwrap();
        let (_, blocked) = rpc.call("save_agent", create_profile(agent)).await;
        assert_eq!(blocked["result"]["isError"], true, "{blocked}");
        assert!(blocked.to_string().contains("ACP policy"), "{blocked}");
        std::fs::write(path, policy.to_string()).unwrap();
    }
}
