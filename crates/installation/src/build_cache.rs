//! One trusted Cargo action store per installation and administrator machine.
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
            "remote": !input.bucket.is_empty(), "publish": input.publish,
        }),
    )?;
    Ok(input)
}

fn policy(db: &Db<'_>, project: Option<uuid::Uuid>) -> Result<Option<Value>> {
    let settings = view(db)?;
    if !settings.enabled {
        return Ok(None);
    }
    let Some(namespace) = db.kv_as::<String>(NAMESPACE)? else {
        return Ok(None);
    };
    let mut plan = json!({"namespace": namespace, "localGiB": settings.local_gi_b});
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
    if backend != "native"
        || mode["mode"] != "administrator"
        || crate::service::policy(&run["snapshot"]["agent"])["sandbox"] != "yolo"
    {
        return Ok(None);
    }
    let project = run["snapshot"]["task"]["projectId"]
        .as_str()
        .and_then(|id| id.parse().ok());
    s.store.read(move |db| policy(db, project)).await
}

pub fn configure(plan: &Value, env: &mut Environment) {
    // A retained job registry may still have the previous turn's policy.
    if env.remove("CAIRN_BUILD_CACHE").is_some()
        && let Some(path) = env.get_mut("PATH")
        && let Some(original) = path.strip_prefix("/opt/cairn-mbx/bin:")
    {
        *path = original.to_owned();
    }
    if plan["backend"] != "native"
        || plan["chat"]["sandbox"] != "yolo"
        || plan["chat"]["planning"] == true
        || plan["nativeMode"]["mode"] != "administrator"
        || !plan["buildCache"].is_object()
    {
        return;
    }
    let Some(path) = env.get("PATH") else { return };
    env.insert("PATH".into(), format!("/opt/cairn-mbx/bin:{path}"));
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
                assert!(policy(db, None)?.is_none());
                let mut input = view(db)?;
                assert_eq!(input.local_gi_b, 100);
                input.enabled = true;
                let mut saved = save(db, input.clone())?;
                assert_eq!(save(db, input).unwrap_err().status, 409);
                let project = uuid::Uuid::new_v4();
                let local = policy(db, Some(project))?.unwrap();
                assert!(local.get("remote").is_none());
                saved.bucket = "build-cache".into();
                saved.region = "auto".into();
                saved.endpoint = "https://abc.r2.cloudflarestorage.com".into();
                let mut saved = save(db, saved)?;
                assert_eq!(policy(db, None)?.unwrap(), local);
                let remote = policy(db, Some(project))?.unwrap();
                assert_eq!(remote["remote"]["project"], project.to_string());
                assert_eq!(remote["remote"]["publish"], false);
                assert_eq!(remote["namespace"], local["namespace"]);
                saved.enabled = false;
                save(db, saved)?;
                assert!(policy(db, Some(project))?.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn only_native_administrator_plans_get_the_shim() {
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
