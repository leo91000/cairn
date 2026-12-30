//! Local administrator caching and opt-in private server access for writable tasks.
use crate::{
    config::id,
    error::{Error, Result},
    process::Environment,
    service::Service,
    store::Db,
};
use cairn_contracts::BuildCacheSettings;
use serde_json::{Value, json};

const KEY: &str = "build-cache";
const NAMESPACE: &str = "build-cache-namespace";

pub(crate) fn view(db: &Db<'_>) -> Result<BuildCacheSettings> {
    Ok(db.kv_as(KEY)?.unwrap_or_default())
}

fn valid_origin(endpoint: &str) -> bool {
    if endpoint.is_empty() {
        return true;
    }
    let Ok(url) = url::Url::parse(endpoint) else {
        return false;
    };
    url.scheme() == "https"
        && url.has_host()
        && url.origin().ascii_serialization() == endpoint
        && endpoint.len() <= 512
}

fn validate(input: &BuildCacheSettings) -> Result<()> {
    if !(1..=4096).contains(&input.local_gi_b) {
        return Err(Error::bad(
            "Choose a local cache target between 1 and 4096 GiB.",
        ));
    }
    let bucket = &input.bucket;
    if !input.server_url.is_empty() {
        if !valid_origin(&input.server_url) {
            return Err(Error::bad(
                "Use an HTTPS cache server origin without a path, credentials or trailing slash.",
            ));
        }
        if !bucket.is_empty() || !input.region.is_empty() || !input.endpoint.is_empty() {
            return Err(Error::bad(
                "Choose either a private cache server or a direct S3 bucket.",
            ));
        }
        return Ok(());
    }
    if input.protected_native || input.virtual_machines {
        return Err(Error::bad(
            "Protected native tasks and VMs require a private cache server.",
        ));
    }
    if bucket.is_empty() {
        if input.publish || !input.endpoint.is_empty() || !input.region.is_empty() {
            return Err(Error::bad("Specify a bucket to use remote caching."));
        }
        return Ok(());
    }

    let label = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    if !(3..=63).contains(&bucket.len())
        || bucket.split('.').any(|part| {
            part.is_empty()
                || part.starts_with('-')
                || part.ends_with('-')
                || !part.bytes().all(label)
        })
        || bucket.parse::<std::net::Ipv4Addr>().is_ok()
    {
        return Err(Error::bad("Enter an S3 bucket name without a path."));
    }
    if !valid_origin(&input.endpoint) {
        return Err(Error::bad(
            "Enter an HTTPS origin without a path, credentials or trailing slash.",
        ));
    }
    if !(1..=64).contains(&input.region.len()) || !input.region.bytes().all(label) {
        return Err(Error::bad(
            "Specify the S3 region. Use auto for Cloudflare R2.",
        ));
    }
    Ok(())
}

pub(crate) fn save(db: &Db<'_>, mut input: BuildCacheSettings) -> Result<BuildCacheSettings> {
    validate(&input)?;
    let current = view(db)?;
    if input.revision != current.revision {
        return Err(Error::conflict(
            "Build cache settings changed. Reload before saving.",
        ));
    }
    if input == current {
        return Ok(current);
    }
    if input.enabled && db.kv_as::<String>(NAMESPACE)?.is_none() {
        db.set(NAMESPACE, &json!(id()), None)?;
    }
    input.revision = id();
    db.set(KEY, &serde_json::to_value(&input)?, None)?;
    db.audit(
        "installation.build-cache.updated",
        &json!({
            "enabled": input.enabled, "localGiB": input.local_gi_b,
            "remote": !input.bucket.is_empty() || !input.server_url.is_empty(),
            "protectedNative": input.protected_native, "virtualMachines": input.virtual_machines,
            "publish": input.publish,
        }),
    )?;
    Ok(input)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Client {
    Administrator,
    Protected,
    Vm,
}

impl Client {
    fn select(backend: &Value, mode: &Value, sandbox: &Value) -> Option<Self> {
        let sandbox = crate::execution::Sandbox::of(sandbox)?;
        if sandbox == crate::execution::Sandbox::ReadOnly {
            return None;
        }
        match (backend.as_str()?, mode["mode"].as_str()) {
            ("native", Some("administrator")) if sandbox == crate::execution::Sandbox::Yolo => {
                Some(Self::Administrator)
            }
            ("native", Some("protected")) => Some(Self::Protected),
            ("firecracker", _) => Some(Self::Vm),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Administrator => "administrator",
            Self::Protected => "protected",
            Self::Vm => "firecracker",
        }
    }
}

fn policy(db: &Db<'_>, client: Client, project: Option<uuid::Uuid>) -> Result<Option<Value>> {
    let settings = view(db)?;
    if !settings.enabled {
        return Ok(None);
    }
    let Some(namespace) = db.kv_as::<String>(NAMESPACE)? else {
        return Ok(None);
    };
    let mut plan = json!({
        "namespace": namespace, "localGiB": settings.local_gi_b, "client": client.key()
    });
    if client == Client::Protected && !settings.protected_native
        || client == Client::Vm && !settings.virtual_machines
    {
        return Ok(None);
    }
    if let Some(project) = project
        && !settings.server_url.is_empty()
    {
        plan["remote"] = json!({
            "project": project, "server": settings.server_url, "publish": settings.publish,
        });
        return Ok(Some(plan));
    }
    // Shared host paths and direct object-store credentials are administrator-only.
    if client != Client::Administrator {
        return Ok(None);
    }
    if let Some(project) = project
        && !settings.bucket.is_empty()
    {
        plan["remote"] = json!({
            "project": project,
            "bucket": settings.bucket,
            "region": settings.region,
            "endpoint": settings.endpoint,
            "publish": settings.publish,
        });
    }
    Ok(Some(plan))
}

pub(crate) async fn for_turn(
    s: &Service,
    run: &Value,
    backend: &Value,
    mode: &Value,
    node: Option<&str>,
) -> Result<Option<Value>> {
    let access = crate::service::policy(&run["snapshot"]["agent"]);
    let Some(client) = Client::select(backend, mode, &access["sandbox"]) else {
        return Ok(None);
    };
    // A trial cannot send its build outputs to an external cache. Without a
    // project, only an administrator's existing local cache can be selected.
    let project = run["snapshot"]["task"]["projectId"]
        .as_str()
        .filter(|_| run["snapshot"]["delegation"] != "comparison")
        .and_then(|id| id.parse().ok());
    let node = node.map(str::to_owned);
    let chat = run["chatId"]
        .as_str()
        .and_then(|id| id.parse::<uuid::Uuid>().ok());
    s.store
        .read(move |db| {
            let Some(mut cache) = policy(db, client, project)? else {
                return Ok(None);
            };
            if let Some(chat) = chat {
                cache["conversation"] = json!(chat);
            }
            // Every administrator workspace on this node shares one mbx ledger.
            // Leave room below memory.high (90%) for agents, fixtures and file cache.
            if client == Client::Administrator
                && let Some(id) = node
                && let Some(node) = db.node(&id)?
            {
                cache["pool"] = compiler_pool(&node.limits);
            }
            Ok(Some(cache))
        })
        .await
}

fn compiler_pool(limits: &cairn_contracts::NodeResources) -> Value {
    json!({
        "cpus": limits.cpu,
        "memoryMiB": limits.memory_mi_b * 7 / 10,
    })
}

const GUARD: &str = "/opt/cairn-mbx/bin/cairn-rustc";

// Cargo gives the environment precedence over config files. Leave resolution
// to Cargo when a project or home config could supply its own wrapper. Do not
// read arbitrary workload files or try to resolve their includes here.
fn cargo_config_present(plan: &Value, env: &Environment) -> bool {
    use std::path::{Path, PathBuf};

    let Some(cwd) = plan["cwd"].as_str().map(Path::new) else {
        return true;
    };
    let home = env
        .get("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env.get("HOME").map(|home| Path::new(home).join(".cargo")));
    cwd.ancestors()
        .map(|dir| dir.join(".cargo"))
        .chain(home)
        .any(|dir| {
            ["config", "config.toml"]
                .iter()
                .any(|name| dir.join(name).try_exists().unwrap_or(true))
        })
}

fn configure_guard(env: &mut Environment, policy: &Value, installed: bool) {
    if !installed
        || env.contains_key("RUSTC_WRAPPER")
        || env.contains_key("CARGO_BUILD_RUSTC_WRAPPER")
    {
        return;
    }
    // A separate, non-credentialed guard survives PATH edits and an unset
    // CAIRN_BUILD_CACHE. Normal cargo launches give rustc directly to mbx.
    let (Some(namespace), Some(cpus), Some(memory)) = (
        policy["namespace"].as_str(),
        policy["pool"]["cpus"].as_u64(),
        policy["pool"]["memoryMiB"].as_u64(),
    ) else {
        return;
    };
    env.insert("CAIRN_BUILD_GUARD".into(), namespace.to_owned());
    env.insert("CAIRN_BUILD_CPUS".into(), cpus.to_string());
    env.insert("CAIRN_BUILD_MEMORY_MIB".into(), memory.to_string());
    if let Some(chat) = policy["conversation"].as_str() {
        env.insert("CAIRN_BUILD_CONVERSATION".into(), chat.to_owned());
    }
    env.insert("CARGO_BUILD_RUSTC_WRAPPER".into(), GUARD.into());
}

pub fn configure(plan: &Value, env: &mut Environment) {
    // A retained job registry may still have the previous turn's policy.
    const ADMIN: &str = "/opt/cairn-mbx/bin";
    const ISOLATED: &str = "/usr/local/lib/cairn-mbx/bin";
    for key in [
        "CAIRN_DEFAULT_BUILD_JOBS",
        "CAIRN_BUILD_MAX_JOBS",
        "CAIRN_BUILD_CPUS",
        "CAIRN_BUILD_MEMORY_MIB",
        "CAIRN_BUILD_CONVERSATION",
    ] {
        env.remove(key);
    }
    if env.remove("CAIRN_BUILD_GUARD").is_some()
        && env
            .get("CARGO_BUILD_RUSTC_WRAPPER")
            .is_some_and(|p| p == GUARD)
    {
        env.remove("CARGO_BUILD_RUSTC_WRAPPER");
    }
    if env.remove("CAIRN_BUILD_CACHE").is_some()
        && let Some(path) = env.get_mut("PATH")
        && let Some((prefix, original)) = path.split_once(':')
        && matches!(prefix, ADMIN | ISOLATED)
    {
        *path = original.to_owned();
    }
    let Some(client) = Client::select(
        &plan["backend"],
        &plan["nativeMode"],
        &plan["chat"]["sandbox"],
    ) else {
        return;
    };
    let cache = &plan["buildCache"];
    // The launchers of the shared cache only exist on Linux.
    if cfg!(windows) || plan["chat"]["planning"] == true || !cache.is_object() {
        return;
    }
    // Legacy plans have no client tag and were exclusively for administrators.
    let prefix = if client == Client::Administrator
        && (cache["client"].is_null() || cache["client"] == client.key())
    {
        ADMIN
    } else if client != Client::Administrator
        && cache["client"] == client.key()
        && cache["remote"]["server"]
            .as_str()
            .is_some_and(|url| !url.is_empty() && valid_origin(url))
    {
        ISOLATED
    } else {
        return;
    };
    let Some(path) = env.get("PATH") else { return };
    env.insert("PATH".into(), format!("{prefix}:{path}"));
    env.insert("CAIRN_BUILD_CACHE".into(), cache.to_string());
    if client == Client::Administrator {
        if let Some(jobs) = plan["nativeBuildJobs"].as_u64() {
            env.insert("CAIRN_DEFAULT_BUILD_JOBS".into(), jobs.to_string());
            if let Some(grant) = plan["resources"]["cpu"].as_u64() {
                env.insert("CAIRN_BUILD_MAX_JOBS".into(), grant.to_string());
            }
        }
        let available = std::path::Path::new(GUARD).is_file() && !cargo_config_present(plan, env);
        configure_guard(env, cache, available);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[tokio::test]
    async fn policy_is_local_by_default_and_remote_is_project_scoped() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                assert!(policy(db, Client::Administrator, None)?.is_none());
                let mut input = view(db)?;
                assert_eq!(input.local_gi_b, 100);
                input.enabled = true;
                let mut saved = save(db, input.clone())?;
                assert_eq!(save(db, input).unwrap_err().status, 409);
                let project = uuid::Uuid::new_v4();
                let local = policy(db, Client::Administrator, Some(project))?.unwrap();
                assert!(local.get("remote").is_none());
                saved.bucket = "build-cache".into();
                saved.region = "auto".into();
                saved.endpoint = "https://abc.r2.cloudflarestorage.com".into();
                let mut saved = save(db, saved)?;
                assert_eq!(policy(db, Client::Administrator, None)?.unwrap(), local);
                let remote = policy(db, Client::Administrator, Some(project))?.unwrap();
                assert_eq!(remote["remote"]["project"], project.to_string());
                assert_eq!(remote["remote"]["publish"], false);
                assert_eq!(remote["namespace"], local["namespace"]);
                saved.enabled = false;
                save(db, saved)?;
                assert!(policy(db, Client::Administrator, Some(project))?.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn comparison_trials_never_receive_remote_cache_configuration() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        s.store
            .transaction(|db| {
                let mut input = view(db)?;
                input.enabled = true;
                input.publish = true;
                input.server_url = "https://cache.internal".into();
                input.virtual_machines = true;
                save(db, input)
            })
            .await
            .unwrap();
        let mut run = json!({
            "snapshot": {
                "task": { "projectId": id() },
                "agent": { "access": { "sandbox": "yolo" } },
            },
        });
        let backend = json!("firecracker");
        let normal = for_turn(&s, &run, &backend, &Value::Null, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(normal["remote"]["publish"], true);
        run["snapshot"]["delegation"] = "comparison".into();
        assert!(
            for_turn(&s, &run, &backend, &Value::Null, None)
                .await
                .unwrap()
                .is_none()
        );
        s.shutdown.cancel();
    }

    #[test]
    fn leave_cargo_config_wrappers_in_control() {
        let root = tempfile::tempdir().unwrap();
        let cargo = root.path().join(".cargo");
        let plan = json!({"cwd": root.path().join("member")});
        let home = root.path().join("cargo-home");
        let mut env = Environment::new();
        env.insert("CARGO_HOME".into(), home.display().to_string());
        for dir in [cargo, home] {
            std::fs::create_dir(&dir).unwrap();
            for name in ["config", "config.toml"] {
                let path = dir.join(name);
                std::fs::write(&path, "[build]\nrustc-wrapper = 'custom'").unwrap();
                assert!(cargo_config_present(&plan, &env));
                std::fs::remove_file(path).unwrap();
            }
        }
    }

    #[test]
    fn compiler_guard_respects_existing_wrappers_and_expires_with_the_grant() {
        let pool = compiler_pool(&cairn_contracts::NodeResources {
            cpu: 24,
            memory_mi_b: 65536,
            disk_mi_b: 1024,
        });
        assert_eq!(pool, json!({"cpus": 24, "memoryMiB": 45875}));
        let cache = json!({"pool": pool, "namespace": id(), "remote": {"bucket": "private"}});
        let mut env = Environment::new();
        configure_guard(&mut env, &cache, false);
        assert!(env.is_empty());
        for key in ["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"] {
            env.insert(key.into(), "custom".into());
            configure_guard(&mut env, &cache, true);
            assert_eq!(env[key], "custom");
            assert!(!env.contains_key("CAIRN_BUILD_GUARD"));
            env.clear();
        }
        configure_guard(&mut env, &cache, true);
        assert_eq!(env["CARGO_BUILD_RUSTC_WRAPPER"], GUARD);
        assert!(!env["CAIRN_BUILD_GUARD"].contains("private"));
        configure(&Value::Null, &mut env);
        assert!(env.is_empty());
    }

    #[test]
    fn only_native_administrator_plans_get_the_legacy_shim() {
        for (backend, mode, sandbox, enabled) in [
            ("native", "protected", "yolo", false),
            ("firecracker", "administrator", "yolo", false),
            ("native", "administrator", "workspace-write", false),
            ("native", "administrator", "read-only", false),
            ("native", "administrator", "yolo", true),
        ] {
            let mut env = Environment::from([("PATH".into(), "/bin".into())]);
            configure(
                &json!({
                    "backend": backend, "nativeMode": {"mode": mode},
                    "nativeBuildJobs": 3, "resources": {"cpu": 6},
                    "chat": {"sandbox": sandbox}, "buildCache": {"localGiB": 100}
                }),
                &mut env,
            );
            assert_eq!(env.contains_key("CAIRN_BUILD_CACHE"), enabled);
            assert_eq!(env["PATH"].starts_with("/opt/cairn-mbx/bin:"), enabled);
            assert_eq!(
                env.get("CAIRN_BUILD_MAX_JOBS").map(String::as_str),
                enabled.then_some("6")
            );
            configure(&Value::Null, &mut env);
            assert!(!env.contains_key("CAIRN_BUILD_MAX_JOBS"));
        }
    }

    #[tokio::test]
    async fn private_server_requires_explicit_client_grants_and_project() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let mut input: BuildCacheSettings = serde_json::from_value(json!({
                    "enabled": true, "bucket": "", "region": "", "endpoint": "",
                    "revision": "default", "localGiB": 100, "publish": false
                }))?;
                assert!(!input.protected_native && !input.virtual_machines);
                input.protected_native = true;
                assert!(validate(&input).is_err());
                input.server_url = "https://cache.internal".into();
                input.bucket = "bucket".into();
                assert!(validate(&input).is_err());
                input.bucket.clear();
                let mut saved = save(db, input)?;
                let project = Some(uuid::Uuid::new_v4());
                assert!(policy(db, Client::Protected, None)?.is_none());
                assert!(policy(db, Client::Vm, project)?.is_none());
                let protected = policy(db, Client::Protected, project)?.unwrap();
                assert_eq!(protected["remote"]["publish"], false);
                assert_eq!(protected["remote"]["server"], saved.server_url);
                assert!(protected["remote"].get("bucket").is_none());
                saved.virtual_machines = true;
                saved.protected_native = false;
                saved.publish = true;
                save(db, saved)?;
                assert!(policy(db, Client::Protected, project)?.is_none());
                let vm = policy(db, Client::Vm, project)?.unwrap();
                assert_eq!(vm["remote"]["publish"], true);
                assert_eq!(
                    vm["remote"],
                    policy(db, Client::Administrator, project)?.unwrap()["remote"]
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn isolated_clients_require_matching_server_plans_on_each_writable_turn() {
        for (backend, client) in [("native", "protected"), ("firecracker", "firecracker")] {
            let mut env = Environment::from([("PATH".into(), "/bin".into())]);
            let mut plan = json!({
                "backend": backend, "nativeMode": {"mode": "protected"},
                "chat": {"sandbox": "workspace-write"},
                "buildCache": {"client": client, "remote": {"server": "https://cache.internal"}}
            });
            for change in [
                "planning",
                "read-only",
                "administrator",
                "bucket",
                "disabled",
            ] {
                configure(&plan, &mut env);
                assert_eq!(env["PATH"], "/usr/local/lib/cairn-mbx/bin:/bin");
                let mut next = plan.clone();
                match change {
                    "planning" => next["chat"]["planning"] = true.into(),
                    "read-only" => next["chat"]["sandbox"] = "read-only".into(),
                    "administrator" => next["buildCache"]["client"] = "administrator".into(),
                    "bucket" => next["buildCache"]["remote"] = json!({"bucket":"direct"}),
                    _ => next["buildCache"] = Value::Null,
                }
                configure(&next, &mut env);
                assert_eq!(env["PATH"], "/bin");
                assert!(!env.contains_key("CAIRN_BUILD_CACHE"));
                plan["chat"]["sandbox"] = "yolo".into();
            }
        }
    }

    #[test]
    fn rejects_credentials_paths_and_invalid_cache_sizes() {
        for endpoint in [
            "https://key@host",
            "http://host",
            "https://host/path",
            "https://host?key=value",
        ] {
            assert!(!valid_origin(endpoint));
        }
        for size in [0, 4097] {
            assert!(
                validate(&BuildCacheSettings {
                    local_gi_b: size,
                    ..Default::default()
                })
                .is_err()
            );
        }
    }
}
