use super::{RelayedInstallation, TestRequest};
use reqwest::StatusCode;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub fn code_worker_for_target(
    target: &Path,
    workers: Option<&std::ffi::OsStr>,
    legacy: Option<std::ffi::OsString>,
    allow_remap: bool,
) -> PathBuf {
    if let Some(workers) = workers {
        let workers: Vec<Value> = serde_json::from_slice(workers.as_encoded_bytes()).unwrap();
        return workers
            .iter()
            .find(|worker| {
                worker["target"]
                    .as_str()
                    .is_some_and(|path| Path::new(path) == target)
            })
            .or_else(|| {
                if !allow_remap {
                    return None;
                }
                if workers.len() == 1 {
                    return workers.first();
                }
                let suffix = PathBuf::from(target.parent()?.file_name()?).join(target.file_name()?);
                let mut matches = workers.iter().filter(|worker| {
                    worker["target"]
                        .as_str()
                        .is_some_and(|path| Path::new(path).ends_with(&suffix))
                });
                let matching = matches.next()?;
                matches.next().is_none().then_some(matching)
            })
            .and_then(|worker| worker["binary"].as_str())
            .map(PathBuf::from)
            .expect("launcher supplied no code worker for this target");
    }
    legacy.map(PathBuf::from).expect(
        "Use pnpm test:backend to build the isolated code worker with matching Cargo features.",
    )
}

pub fn code_worker() -> PathBuf {
    let target = Path::new(env!("CARGO_BIN_EXE_cairn-beacon"))
        .parent()
        .unwrap();
    let workers = std::env::var_os("CAIRN_TEST_CODE_WORKERS");
    code_worker_for_target(
        target,
        workers.as_deref(),
        std::env::var_os("CAIRN_TEST_CODE_WORKER"),
        std::env::var_os("CAIRN_TEST_REUSED_BUILD").is_some(),
    )
}

pub async fn invalidate_mcp_grant(relay: &RelayedInstallation, grant: &Value, invalidation: &str) {
    match invalidation {
        "revoke" => {
            let installation = relay.session["installations"][0]["id"].as_str().unwrap();
            relay
                .owner_session_request(
                    reqwest::Method::DELETE,
                    &format!(
                        "/api/installations/{installation}/tokens/{}",
                        grant["id"].as_str().unwrap()
                    ),
                )
                .expect_status(StatusCode::OK)
                .await;
        }
        "expire" => {
            use sha2::{Digest, Sha256};
            let changed = sqlx_core::query::query(
                "UPDATE mcp_tokens SET expires_at = now() - interval '1 second' WHERE digest = $1",
            )
            .bind(hex::encode(Sha256::digest(
                grant["token"].as_str().unwrap().as_bytes(),
            )))
            .execute(&relay.app.pool)
            .await
            .unwrap();
            assert_eq!(changed.rows_affected(), 1);
        }
        _ => assert_eq!(invalidation, "none"),
    }
}

/// Hold a single worker invocation until the test explicitly releases it.
pub struct WorkerGate {
    pub wrapper: PathBuf,
    ready: PathBuf,
    release: std::fs::File,
}

impl WorkerGate {
    pub fn new(relay: &RelayedInstallation, worker: &Path) -> Self {
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};

        let ready = relay.root.path().join("worker-ready");
        let resume = relay.root.path().join("worker-resume");
        let fifo = std::ffi::CString::new(resume.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let release = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&resume)
            .unwrap();

        let wrapper = relay.root.path().join("gated-worker");
        let quote = |path: &Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"));
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nset -eu\n: > {}\nIFS= read -r release < {}\nexec {} \"$@\"\n",
                quote(&ready),
                quote(&resume),
                quote(worker),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

        Self {
            wrapper,
            ready,
            release,
        }
    }

    pub async fn wait_for_start(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !self.ready.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("worker must reach its release gate");
    }

    pub fn release(&mut self) {
        std::io::Write::write_all(&mut self.release, b"continue\n").unwrap();
    }
}
