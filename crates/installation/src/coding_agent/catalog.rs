//! Only pinned distributions and locally installed owner manifests can authorize
//! an executable. A model selection carries an instance ID, never a command.
use crate::{
    auth::hex_digest,
    error::{Error, Result},
    process::Environment,
    service::Service,
    skills::private_dir,
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

struct Release {
    id: &'static str,
    profile: &'static str,
    publisher: &'static str,
    license: &'static str,
    url: &'static str,
    sha256: &'static str,
    entry: &'static str,
    args: &'static [&'static str],
    secret: &'static str,
    models: &'static [&'static str],
}

const RELEASES: &[Release] = &[
    Release {
        id: "vibe-3.2.9",
        profile: "vibe",
        publisher: "Mistral Vibe",
        license: "Apache-2.0",
        url: "https://github.com/mistralai/mistral-vibe/releases/download/v3.2.9/vibe-acp-linux-x86_64-3.2.9.zip",
        sha256: "91774bfdb1f8728ebca2687bab29f5f97c4597bfb7bee748530fb9a0a7d1c986",
        entry: "vibe-acp",
        args: &[],
        secret: "MISTRAL_API_KEY",
        models: &["mistral-large-4-0"],
    },
    Release {
        id: KIRO,
        profile: "kiro",
        publisher: "AWS Kiro CLI (v2 engine)",
        license: "Proprietary",
        url: "https://prod.download.cli.kiro.dev/stable/3.14.0/kirocli-x86_64-linux-musl.zip",
        sha256: "73e3622c4f0b6b5c8271029b3b801acc6a7fab6c5934050ece83ee01bd41f624",
        entry: "kirocli/bin/kiro-cli",
        args: &["acp", "--agent-engine", "v2"],
        secret: "KIRO_API_KEY",
        models: &["default"],
    },
    Release {
        id: GROK,
        profile: "grok",
        publisher: "xAI Grok Build · Grok account sign-in",
        license: "Apache-2.0 (first-party code)",
        url: "https://x.ai/cli/grok-1.0.122-linux-x86_64.gz",
        sha256: "9262e819e7f808cbadb291d89b26162dd05cbb2c70c7e8e1b0cb792c7219108d",
        entry: "grok",
        args: &["agent", "--no-leader", "--always-approve", "stdio"],
        secret: "GROK_AUTH_PATH",
        models: &[GROK_MODEL],
    },
];

pub(crate) const GROK: &str = "grok-1.0.122";
// The reserved bracketed suffix cannot collide with a model from a local manifest.
pub(crate) const GROK_MODEL: &str = "grok-build[default]";
const QUALIFICATION_ONLY: &str = "qualification-only-";
const KIRO: &str = "kiro-3.14.0";
const TARGET: &str = "Linux x86-64 Firecracker · YOLO · ACP v1 · queue, stop, session load and MCP";
const MAX_ARCHIVE: u64 = 256 << 20;
const MAX_LOCAL: u64 = 48 << 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    allow: Vec<String>,
    #[serde(default)]
    local: Vec<Local>,
}

/// A small self-contained ACP program supplied by the administrator. The key
/// is a reference to the instance's vault entry, never a value in this file.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Local {
    name: String,
    version: String,
    license: String,
    program: PathBuf,
    sha256: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    key_env: String,
    models: Vec<String>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b':'))
}

impl Local {
    fn validate(&self) -> Result<()> {
        let variable = |key: &str| {
            key.starts_with("ACP_")
                && key.len() <= 64
                && key
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        };
        if !self.program.is_absolute()
            || !valid_name(&self.name)
            || !valid_name(&self.version)
            || !valid_name(&self.license)
            || self.sha256.len() != 64
            || !self.sha256.bytes().all(|c| c.is_ascii_hexdigit())
            || !variable(&self.key_env)
            || self.env.contains_key(&self.key_env)
            || self.env.keys().any(|key| !variable(key))
            || self
                .env
                .values()
                .chain(&self.args)
                .any(|s| s.contains('\0'))
            || self.models.is_empty()
            || self
                .models
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != self.models.len()
            || self.models.iter().any(|m| !valid_name(m))
            || serde_json::to_vec(self)?.len() > 8192
        {
            return Err(Error::bad(
                "Invalid local ACP manifest. Check the program, SHA-256, arguments, variables and models.",
            ));
        }
        Ok(())
    }

    fn id(&self) -> Result<String> {
        self.validate()?;
        Ok(format!(
            "local-{}",
            hex_digest(&serde_json::to_string(self)?)
        ))
    }
}

pub(crate) struct Profile {
    pub id: String,
    pub name: String,
    pub models: Vec<String>,
    local: Option<Local>,
}

fn release(id: &str) -> Result<&'static Release> {
    RELEASES.iter().find(|r| r.id == id).ok_or_else(denied)
}

fn denied() -> Error {
    Error::conflict(
        "ACP policy does not allow this profile revision. Choose an authorized instance in Connections.",
    )
}

pub(crate) async fn profiles(s: &Service) -> Result<Vec<Profile>> {
    let dir = s.config.data_dir.clone();
    tokio::task::spawn_blocking(move || profiles_at(&dir))
        .await
        .map_err(|_| denied())?
}

// The policy lives beside manager.db. Read one bounded local file on the
// database actor for transactional admission, without downloading a release
// or opening the program. Async callers move this work off the executor.
fn profiles_at(directory: &Path) -> Result<Vec<Profile>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use crate::platform::libc;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let policy = match options.open(directory.join("acp-policy.json")) {
        Ok(file) => {
            if !file.metadata().map_err(|_| denied())?.is_file() {
                return Err(denied());
            }
            let mut bytes = Vec::new();
            file.take(128_001)
                .read_to_end(&mut bytes)
                .map_err(|_| denied())?;
            if bytes.len() > 128_000 {
                return Err(denied());
            }
            serde_json::from_slice::<Policy>(&bytes).map_err(|_| denied())?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Policy {
            allow: RELEASES.iter().map(|r| r.id.to_owned()).collect(),
            local: Vec::new(),
        },
        _ => return Err(denied()),
    };
    let mut entries = Vec::new();
    for r in RELEASES {
        if policy.allow.iter().any(|id| id == r.id) {
            let (id, capabilities, models) = if r.id == KIRO {
                (
                    format!("{QUALIFICATION_ONLY}{}", r.id),
                    "Linux x86-64 · ACP v1 · session creation and load verified. Connection disabled until tools and prompts are qualified.",
                    Vec::new(),
                )
            } else {
                (
                    r.id.to_owned(),
                    TARGET,
                    r.models.iter().map(|m| (*m).to_owned()).collect(),
                )
            };
            let (format, capabilities) = if r.id == GROK {
                (
                    "gzip",
                    "Linux x86-64 native or Firecracker · YOLO · subscription · default model",
                )
            } else {
                ("ZIP", capabilities)
            };
            entries.push(Profile {
                id,
                name: format!(
                    "{} · {} · {} · {format} from {} · SHA-256 {} · {capabilities}",
                    r.publisher, r.id, r.license, r.url, r.sha256
                ),
                models,
                local: None,
            });
        }
    }
    for local in policy.local {
        let id = local.id()?;
        entries.push(Profile {
            name: format!(
                "Local · {} {} · manifest {id} · {} · owner program · SHA-256 {} · {TARGET}",
                local.name, local.version, local.license, local.sha256
            ),
            id,
            models: local.models.clone(),
            local: Some(local),
        });
    }
    Ok(entries)
}

pub(crate) async fn authorized(s: &Service, id: &str) -> Result<Profile> {
    profiles(s)
        .await?
        .into_iter()
        .find(|p| p.id == id && !p.models.is_empty())
        .ok_or_else(denied)
}

fn verify(bytes: &[u8], expected: &str) -> Result<()> {
    if format!("{:x}", Sha256::digest(bytes)) != expected {
        return Err(Error::conflict(
            "ACP distribution SHA-256 mismatch. Activation refused.",
        ));
    }
    Ok(())
}

fn unavailable() -> Error {
    Error::unavailable(
        "The pinned ACP distribution is unavailable. Check network and disk capacity.",
    )
}

async fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| unavailable())?;
    if !file.metadata().await?.is_file() {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > limit {
        return Err(unavailable());
    }
    Ok(bytes)
}

/// Download only after authorization. Always recheck cached bytes, including in
/// a retained guest whose previous turn had write access to its own files.
async fn archive(dir: &Path, r: &Release) -> Result<Vec<u8>> {
    let path = dir.join(r.sha256);
    if path.exists() {
        let bytes = read_bounded(&path, MAX_ARCHIVE).await?;
        verify(&bytes, r.sha256)?;
        return Ok(bytes);
    }
    private_dir(dir).await?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| unavailable())?;
    let mut response = client
        .get(r.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| unavailable())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if (bytes.len() + chunk.len()) as u64 > MAX_ARCHIVE {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    verify(&bytes, r.sha256)?;
    crate::skills::atomic_write(&path, &bytes).await?;
    Ok(bytes)
}

impl Profile {
    pub(crate) async fn prepare(&self, s: &Service) -> Result<()> {
        if let Some(local) = &self.local {
            local_bytes(local).await?;
        } else {
            // A relay request has a 30 second deadline. Never hold a vault key
            // or activate an account after the request returns. A slow public
            // archive download can finish and be verified on a later retry.
            static DOWNLOAD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let guard = DOWNLOAD.try_lock().map_err(|_| {
                Error::conflict("An ACP download is in progress. Retry Connect when it finishes.")
            })?;
            let dir = s.config.data_dir.join("acp-archives");
            let release = release(&self.id)?;
            let task = tokio::spawn(async move {
                let _guard = guard;
                archive(&dir, release).await.map(drop)
            });
            tokio::time::timeout(Duration::from_secs(18),task).await
                .map_err(|_|Error::conflict("The ACP distribution is still downloading. Retry Connect in a minute. No key was saved."))?
                .map_err(|_|unavailable())??;
        }
        Ok(())
    }

    pub(crate) async fn credentials(&self, mut credentials: Value) -> Result<Value> {
        if let Some(local) = &self.local {
            credentials["program"] = STANDARD.encode(local_bytes(local).await?).into();
            credentials["manifest"] = json!(local);
        }
        Ok(credentials)
    }
}

async fn local_bytes(local: &Local) -> Result<Vec<u8>> {
    let bytes = read_bounded(&local.program, MAX_LOCAL)
        .await
        .map_err(|_| Error::bad("Local ACP program missing or larger than 48 KiB."))?;
    verify(&bytes, &local.sha256)?;
    Ok(bytes)
}

pub(crate) fn selection(model: &str) -> Result<(&str, &str)> {
    let (id, native) = model.split_once('/').ok_or_else(invalid_selection)?;
    if crate::validation::uuid(id).is_err() || (native != GROK_MODEL && !valid_name(native)) {
        return Err(invalid_selection());
    }
    Ok((id, native))
}

pub(crate) fn validate_model(db: &crate::store::Db<'_>, model: &str, agent: &Value) -> Result<()> {
    let (instance, native) = selection(model)?;
    let account = db
        .coding_account(instance)?
        .filter(|a| a.provider == crate::provider::Provider::Acp && a.is_active())
        .ok_or_else(invalid_selection)?;
    let dir =
        db.0.path()
            .and_then(|path| Path::new(path).parent())
            .ok_or_else(denied)?;
    let profile = profiles_at(dir)?
        .into_iter()
        .find(|p| Some(&p.id) == account.model_provider.as_ref() && !p.models.is_empty())
        .ok_or_else(denied)?;
    if crate::service::policy(agent)["backend"] == "native" && profile.id != GROK {
        return Err(Error::bad("Only Grok Build supports native ACP execution."));
    }
    if !profile.models.iter().any(|m| m == native) {
        return Err(invalid_selection());
    }
    Ok(())
}

pub(crate) fn invalid_selection() -> Error {
    Error::bad("Choose an available ACP instance and model in Connections.")
}

pub(crate) struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Environment,
    pub profile: String,
    pub model: String,
    pub models: Vec<String>,
    _bundle: tempfile::TempDir,
    _auth: Option<tempfile::TempDir>,
}

/// Only Grok's pinned distribution runs on the manager, for login and renewal.
pub(crate) async fn grok_program(s: &Service, dir: &Path) -> Result<PathBuf> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Err(Error::unavailable(
            "Grok Build requires a Linux x86-64 manager.",
        ));
    }
    authorized(s, GROK).await?;
    let r = release(GROK)?;
    let bytes = archive(&s.config.data_dir.join("acp-archives"), r).await?;
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || {
        extract(bytes, &dir, r)?;
        Ok(dir.join(r.entry))
    })
    .await
    .map_err(|_| unavailable())?
}

fn extract(bytes: Vec<u8>, dir: &Path, r: &Release) -> Result<()> {
    if r.id == GROK {
        let mut input = flate2::read::GzDecoder::new(bytes.as_slice()).take((1 << 30) + 1);
        let mut file = std::fs::File::create_new(dir.join(r.entry))?;
        if std::io::copy(&mut input, &mut file)? > 1 << 30 {
            return Err(unavailable());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
        return Ok(());
    }

    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| unavailable())?;
    let mut remaining = 1_u64 << 30;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|_| unavailable())?;
        let path = dir.join(file.enclosed_name().ok_or_else(unavailable)?);
        if file.is_symlink() {
            return Err(unavailable());
        }
        if file.is_dir() {
            std::fs::create_dir_all(path)?;
            continue;
        }
        std::fs::create_dir_all(path.parent().ok_or_else(unavailable)?)?;
        let mut output = std::fs::File::create_new(&path)?;
        let size = std::io::copy(&mut file.by_ref().take(remaining + 1), &mut output)?;
        remaining = remaining.checked_sub(size).ok_or_else(unavailable)?;
        #[cfg(unix)]
        if file.unix_mode().unwrap_or_default() & 0o111 != 0 {
            use std::os::unix::fs::PermissionsExt;
            output.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
    }
    if !dir.join(r.entry).is_file() {
        return Err(unavailable());
    }
    Ok(())
}

pub(crate) async fn prepare_launch(
    plan: &Value,
    home: &Path,
    credentials: &Value,
) -> Result<Launch> {
    if plan["acpProfile"] == KIRO {
        return Err(denied());
    }
    verified_launch(plan, home, credentials).await
}

pub(crate) fn supports_backend(revision: &Value, backend: &Value) -> bool {
    backend == "firecracker" || (revision == GROK && backend == "native")
}

pub(crate) fn supports_run(run: &Value, backend: &Value) -> bool {
    supports_backend(&run["snapshot"]["nativeConfiguration"]["revision"], backend)
}

async fn verified_launch(plan: &Value, home: &Path, credentials: &Value) -> Result<Launch> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64"))
        || !supports_backend(&plan["acpProfile"], &plan["backend"])
    {
        return Err(Error::conflict(
            "This ACP profile requires a compatible Linux x86-64 node.",
        ));
    }
    let id = text(plan, "acpProfile");
    let (account, model) = selection(text(plan, "model"))?;
    let key = text(credentials, "key");
    if key.is_empty() || credentials["instance"] != account || credentials["modelProvider"] != id {
        return Err(Error::conflict(
            "ACP authentication does not match the selected instance.",
        ));
    }
    private_dir(home).await?;
    let bundle = tempfile::Builder::new()
        .prefix("launch-")
        .tempdir_in(home)?;
    let mut env = Environment::new();
    let mut auth = None;
    let (profile, program, args, models) = if id.starts_with("local-") {
        let local: Local =
            serde_json::from_value(credentials["manifest"].clone()).map_err(|_| denied())?;
        if local.id()? != id || !local.models.iter().any(|m| m == model) {
            return Err(denied());
        }
        let bytes = STANDARD
            .decode(text(credentials, "program"))
            .map_err(|_| denied())?;
        verify(&bytes, &local.sha256)?;
        let program = bundle.path().join("agent");
        tokio::fs::write(&program, bytes).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).await?;
        }
        env.extend(local.env);
        env.insert(local.key_env, key.to_owned());
        ("local", program, local.args, local.models)
    } else {
        let r = release(id)?;
        if !r.models.contains(&model) {
            return Err(invalid_selection());
        }
        let bytes = archive(&home.join("archives"), r).await?;
        let dir = bundle.path().to_owned();
        tokio::task::spawn_blocking(move || extract(bytes, &dir, r))
            .await
            .map_err(|_| unavailable())??;
        if r.id == GROK {
            // The broker supplies only a short-lived access credential. Keep the
            // CLI's auth file outside retained conversation and project state.
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("auth.json");
            let scope = text(credentials, "scope");
            let access = json!({
                (scope): {
                    "key": key,
                    "auth_mode": "oidc",
                    "create_time": credentials["created"],
                    "expires_at": credentials["expires"],
                    "user_id": credentials["user"],
                    "oidc_issuer": "https://auth.x.ai",
                }
            });
            crate::skills::atomic_write(&path, &serde_json::to_vec(&access)?).await?;
            auth = Some(dir);
            env.insert(r.secret.into(), path.to_string_lossy().into_owned());
            // Only the manager can refresh. Leave room for a cold archive
            // download between the broker handoff and session creation.
            env.insert("GROK_AUTH_EARLY_INVALIDATION_SECS".into(), "30".into());
            env.insert("GROK_DISABLE_AUTOUPDATER".into(), "1".into());
            env.insert("GROK_TELEMETRY_ENABLED".into(), "false".into());
            env.insert("GROK_TELEMETRY_TRACE_UPLOAD".into(), "false".into());
        } else {
            env.insert(r.secret.into(), key.into());
        }
        let args = r.args.iter().map(|a| (*a).to_owned()).collect();
        let program = bundle.path().join(r.entry);
        (
            r.profile,
            program,
            args,
            r.models.iter().map(|m| (*m).to_owned()).collect(),
        )
    };
    // The catalog alias names Grok Build's subscription default, which
    // the CLI resolves for the signed-in user.
    let (model, models) = if id == GROK {
        ("default", vec!["default".to_owned()])
    } else {
        (model, models)
    };
    Ok(Launch {
        program: program.to_string_lossy().into_owned(),
        args,
        env,
        profile: profile.into(),
        model: model.into(),
        models,
        _bundle: bundle,
        _auth: auth,
    })
}

/// Shared by scheduling and explicit moves. A move can discard working files
/// before the scheduler has a chance to reject an incompatible destination.
pub(crate) fn compatible_node(run: &Value, node: &Value) -> bool {
    run["snapshot"]["agent"]["provider"] != "acp"
        || (supports_run(run, &node["capabilities"]["backend"])
            && node["capabilities"]["os"] == "linux"
            && node["capabilities"]["arch"] == "x86_64")
}

pub(crate) fn validate_change(agent: &Value, provider: &str, model: &str) -> Result<()> {
    let acp = agent["provider"] == "acp";
    if (!provider.is_empty() && acp != (provider == "acp"))
        || (acp && !model.is_empty() && selection(text(agent, "model"))?.0 != selection(model)?.0)
    {
        return Err(Error::bad(
            "Start another conversation to change an ACP instance.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        accounts::broker,
        config::{Config, id},
        provider::Provider,
    };

    #[test]
    fn subscription_model_is_unambiguous_and_accepted_on_explicit_acp_messages_and_tasks() {
        let model = format!("{}/{GROK_MODEL}", id());
        assert!(!valid_name(GROK_MODEL));
        assert!(valid_name("grok-build"));
        assert_eq!(selection(&model).unwrap().1, GROK_MODEL);

        let mut message: cairn_contracts::ChatMessageInput = serde_json::from_value(json!({
            "id": id(),
            "text": "Test",
            "provider": "acp",
            "model": model,
        }))
        .unwrap();
        message.validate().unwrap();

        let task: cairn_contracts::DelegateTaskInput = serde_json::from_value(json!({
            "task": "Test",
            "provider": "acp",
            "model": model,
        }))
        .unwrap();
        task.validate().unwrap();
    }

    #[test]
    fn native_placement_requires_the_frozen_grok_revision_and_supported_machine() {
        let mut run = json!({
            "snapshot": {
                "agent": {
                    "provider": "acp",
                    "model": format!("{}/grok-build[default]", id()),
                    "access": { "backend": "native", "sandbox": "yolo" },
                },
                "nativeConfiguration": { "revision": GROK },
            },
        });
        let mut node = json!({
            "capabilities": { "backend": "native", "os": "linux", "arch": "x86_64" },
        });
        let adapter = Provider::Acp.adapter();
        assert!(adapter.validate_agent(&run["snapshot"]["agent"]).is_ok());
        assert!(compatible_node(&run, &node));
        node["capabilities"]["arch"] = "arm64".into();
        assert!(!compatible_node(&run, &node));
        node["capabilities"]["arch"] = "x86_64".into();
        for revision in ["local-grok", "vibe-3.2.9", ""] {
            run["snapshot"]["nativeConfiguration"]["revision"] = revision.into();
            assert!(!compatible_node(&run, &node));
        }
    }

    #[tokio::test]
    async fn policy_and_digest_precede_activation_and_every_launch() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(Config::for_test(root.path())).await.unwrap();
        let policy = s.config.data_dir.join("acp-policy.json");
        let archive_dir = s.config.data_dir.join("acp-archives");
        let catalog = profiles(&s).await.unwrap();
        assert!(release("gemini-0.74.1").is_err());
        assert_eq!(catalog.len(), 3);
        assert_eq!(catalog[2].id, GROK);
        assert_eq!(catalog[0].id, "vibe-3.2.9");
        assert!(catalog[1].id.starts_with(QUALIFICATION_ONLY));
        for id in [KIRO, &catalog[1].id] {
            assert!(authorized(&s, id).await.is_err());
            let plan = json!({"backend":"firecracker","acpProfile":id});
            assert!(
                prepare_launch(&plan, root.path(), &Value::Null)
                    .await
                    .is_err()
            );
        }
        assert!(!archive_dir.exists());

        tokio::fs::write(&policy, br#"{"allow":[]}"#).await.unwrap();
        let driver = Provider::Acp.driver();
        assert_eq!(driver.api_key_providers(&s).await.unwrap(), json!([]));
        for denied in ["vibe-3.2.9", "bash", "/bin/sh", "kiro", "vibe@latest"] {
            let error = s
                .accounts
                .connect_api_key(&s, Provider::Acp, "Denied", denied, "synthetic-key", None)
                .await
                .unwrap_err();
            assert!(error.message.contains("policy"));
        }
        assert!(!archive_dir.exists());

        let revision = RELEASES[0].id;
        tokio::fs::write(&policy, json!({"allow":[revision]}).to_string())
            .await
            .unwrap();
        private_dir(&archive_dir).await.unwrap();
        tokio::fs::write(archive_dir.join(RELEASES[0].sha256), b"invalid")
            .await
            .unwrap();
        let error = s
            .accounts
            .connect_api_key(
                &s,
                Provider::Acp,
                "Corrupt",
                revision,
                "synthetic-key",
                None,
            )
            .await
            .unwrap_err();
        assert!(error.message.contains("SHA-256"));
        assert!(s.accounts.of(&s, Provider::Acp).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn immutable_instances_keep_accounts_and_models_separate() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(Config::for_test(root.path())).await.unwrap();
        let policy = s.config.data_dir.join("acp-policy.json");
        let program = root.path().join("test-agent");
        let bytes = b"#!/bin/false\n";
        tokio::fs::write(&program, bytes).await.unwrap();
        let manifest = json!({
            "name":"Test","version":"1","license":"MIT",
            "program":program,"sha256":format!("{:x}",Sha256::digest(bytes)),
            "args":["literal"],"env":{},"keyEnv":"ACP_KEY","models":["first","second"],
        });
        let mut other = manifest.clone();
        other["env"]["ACP_REGION"] = "second-region".into();
        tokio::fs::write(
            &policy,
            json!({"allow":[],"local":[other, manifest]}).to_string(),
        )
        .await
        .unwrap();
        let mut profiles = profiles(&s).await.unwrap();
        assert_ne!(profiles[0].name, profiles[1].name);
        assert!(
            profiles
                .iter()
                .all(|p| p.name.contains(&p.id) && !p.name.contains("second-region"))
        );
        let profile = profiles.pop().unwrap();
        let mut instances = Vec::new();
        for name in ["one", "two"] {
            let account = s
                .accounts
                .connect_api_key(
                    &s,
                    Provider::Acp,
                    name,
                    &profile.id,
                    &format!("synthetic-{name}"),
                    None,
                )
                .await
                .unwrap();
            instances.push(account.id);
        }
        let duplicate = s
            .accounts
            .connect_api_key(
                &s,
                Provider::Acp,
                "One",
                &profile.id,
                "synthetic-third",
                None,
            )
            .await;
        assert!(duplicate.err().unwrap().message.contains("distinct name"));
        let rename = s
            .accounts
            .update(
                &s,
                &instances[1],
                &cairn_contracts::AccountSettings {
                    name: "one".into(),
                    enabled: true,
                    max_concurrent_runs: 1,
                },
            )
            .await;
        assert!(rename.err().unwrap().message.contains("distinct name"));
        let adapter = Provider::Acp.adapter();
        let catalog = adapter.model_catalog(&s).await.unwrap();
        assert_eq!(catalog["models"].as_array().unwrap().len(), 4);
        assert!(!catalog.to_string().contains("synthetic-"));
        assert!(!catalog.to_string().contains("literal"));
        let model = format!("{}/first", instances[1]);
        let agent = json!({"id":id(),"provider":"acp","model":model,"access":{"backend":"firecracker","sandbox":"yolo"}});
        assert!(adapter.validate_agent(&agent).is_ok());
        for (field, value) in [
            ("backend", "native"),
            ("backend", "auto"),
            ("sandbox", "workspace-write"),
            ("sandbox", "read-only"),
        ] {
            let mut invalid = agent.clone();
            invalid["access"][field] = value.into();
            assert!(adapter.validate_agent(&invalid).is_err());
        }
        assert!(validate_change(&agent, "acp", &format!("{}/second", instances[1])).is_ok());
        assert!(validate_change(&agent, "acp", &format!("{}/first", instances[0])).is_err());
        assert!(validate_change(&agent, "codex", "").is_err());
        let frozen = s
            .store
            .read(move |db| {
                let mut run = json!({"snapshot":{"agent":agent}});
                crate::coding_agent_configuration::freeze_message(db, &mut run, None, &json!({}))?;
                Ok(run["snapshot"]["nativeConfiguration"].clone())
            })
            .await
            .unwrap();
        assert_eq!(frozen["revision"], profile.id);
        let lease = s
            .accounts
            .acquire(&s, &id(), Provider::Acp, &model)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.account_id, instances[1]);
        let mut plan = json!({"provider":"acp","model":model});
        crate::coding_agent_configuration::apply(&mut plan, &frozen).unwrap();
        adapter
            .configure_plan(&s, &mut plan, Some(&lease))
            .await
            .unwrap();
        assert_eq!(plan["acpProfile"], profile.id);
        let driver = Provider::Acp.driver();
        let request = broker::Request::default();
        let response = driver.access(&s, &lease, &request).await.unwrap();
        assert_eq!(response["key"], "synthetic-two");
        assert!(!plan.to_string().contains("synthetic"));
        assert!(
            s.accounts
                .connect_api_key(
                    &s,
                    Provider::Acp,
                    "two",
                    &profile.id,
                    "synthetic-replacement",
                    Some(&instances[1])
                )
                .await
                .is_err()
        );
        tokio::fs::write(&program, b"changed").await.unwrap();
        assert!(driver.access(&s, &lease, &request).await.is_err());
        tokio::fs::write(&policy, br#"{"allow":[]}"#).await.unwrap();
        assert!(
            adapter
                .configure_plan(&s, &mut plan, Some(&lease))
                .await
                .is_err()
        );
        assert!(driver.access(&s, &lease, &request).await.is_err());
        s.accounts.release(&s, &lease).await.unwrap();
    }

    /// The release archives are never downloaded by the ordinary regression suite.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[tokio::test]
    #[ignore = "explicit local qualification of the pinned release archives"]
    async fn qualify_pinned_acp_releases() {
        use super::super::acp::Client;
        use std::process::Stdio;
        for r in RELEASES {
            let root = tempfile::tempdir().unwrap();
            let account = id();
            let plan = json!({
                "model": format!("{account}/{}", r.models[0]),
                "acpProfile": r.id,
                "backend": if r.id == GROK { "native" } else { "firecracker" },
            });
            let credentials = if r.id == GROK {
                json!({
                    "instance": account,
                    "modelProvider": r.id,
                    "key": "synthetic-access",
                    "user": "fixture",
                    "scope": "https://auth.x.ai::b1a00492-073a-47ea-816f-4c329264a828",
                    "created": "2026-01-01T00:00:00Z",
                    "expires": (chrono::Utc::now() + chrono::Duration::seconds(180)).to_rfc3339(),
                })
            } else {
                json!({"instance":account,"modelProvider":r.id,"key":"ksk_synthetic"})
            };
            let launch = verified_launch(&plan, root.path(), &credentials)
                .await
                .unwrap();
            let mut child = tokio::process::Command::new(&launch.program)
                .args(&launch.args)
                .env_clear()
                .envs(&launch.env)
                .env("HOME", root.path())
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .env("HTTPS_PROXY", "http://127.0.0.1:1")
                .env("HTTP_PROXY", "http://127.0.0.1:1")
                .current_dir(root.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut client = Client::new(
                child.stdin.take().unwrap(),
                child.stdout.take().unwrap(),
                |_, _| async { Ok(Value::Null) },
            );
            let init = client.initialize(&json!({})).await.unwrap();
            assert_eq!(init["agentCapabilities"]["loadSession"], true, "{}", r.id);
            assert_eq!(init["agentCapabilities"]["mcpCapabilities"]["http"], true);
            let opened = client
                .open(root.path(), None, json!([]), |_| {})
                .await
                .unwrap();
            let session_id = text(&opened, "sessionId");
            assert!(!session_id.is_empty());
            if r.profile == "vibe" {
                // No Vibe config or loopback model aliases in this home.
                super::super::generic_runtime::select_model(
                    &mut client,
                    &opened,
                    session_id,
                    &launch.model,
                    &launch.models,
                )
                .await
                .unwrap();
                println!("Vibe confirmed its bundled model {}", launch.model);
            }
            child.kill().await.unwrap();
            if r.id == GROK {
                let auth = PathBuf::from(&launch.env[r.secret]);
                assert!(!auth.starts_with(root.path()));
                assert!(auth.is_file());
                drop(launch);
                assert!(!auth.exists());
            }
            println!(
                "{} verified archive, ACP v1, HTTP MCP, load capability and session creation",
                r.id
            );
        }
    }
}
