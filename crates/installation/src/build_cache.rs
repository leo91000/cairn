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
) -> Result<Option<Value>> {
    let access = crate::service::policy(&run["snapshot"]["agent"]);
    let Some(client) = Client::select(backend, mode, &access["sandbox"]) else {
        return Ok(None);
    };
    let project = run["snapshot"]["task"]["projectId"]
        .as_str()
        .and_then(|id| id.parse().ok());
    s.store.read(move |db| policy(db, client, project)).await
}

pub fn configure(plan: &Value, env: &mut Environment) {
    // A retained job registry may still have the previous turn's policy.
    const ADMIN: &str = "/opt/cairn-mbx/bin";
    const ISOLATED: &str = "/usr/local/lib/cairn-mbx/bin";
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
    if plan["chat"]["planning"] == true || !cache.is_object() {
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
    env.insert("CAIRN_BUILD_CACHE".into(), plan["buildCache"].to_string());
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
                    "chat": {"sandbox": sandbox}, "buildCache": {"localGiB": 100}
                }),
                &mut env,
            );
            assert_eq!(env.contains_key("CAIRN_BUILD_CACHE"), enabled);
            assert_eq!(env["PATH"].starts_with("/opt/cairn-mbx/bin:"), enabled);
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
