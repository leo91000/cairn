use crate::{
    config::Config,
    error::{Error, Result},
};
use std::{collections::HashMap, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

pub type Environment = HashMap<String, String>;

/// Completes when the system or a person asks this process to stop.
pub async fn stop_requested() {
    use crate::platform::signal::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate()).expect("signal handler");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

pub fn storage_key(key: &str) -> bool {
    key.starts_with("AWS_") || key.starts_with("ARCHIVE_") || key.starts_with("STORAGE_S3_")
}

pub fn remove_storage_environment(env: &mut Environment) {
    env.retain(|key, _| !storage_key(key));
}

pub fn codex_environment(config: &Config, home: &Path) -> Environment {
    let mut env = std::env::vars().collect::<Environment>();
    remove_storage_environment(&mut env);
    env.insert("HOME".into(), config.home.to_string_lossy().into_owned());
    env.insert("CODEX_HOME".into(), home.to_string_lossy().into_owned());
    for key in ["CODEX_API_KEY", "OPENAI_API_KEY", "CODEX_THREAD_ID"] {
        env.remove(key);
    }
    env
}

pub fn command(binary: &str, args: &[String], env: &Environment, cwd: Option<&Path>) -> Command {
    let mut command = Command::new(binary);
    command
        .args(args)
        .env_clear()
        // Legacy storage credentials never reach child processes.
        .envs(env.iter().filter(|(key, _)| !storage_key(key)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command
}

pub struct Output {
    pub success: bool,
    pub(crate) exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub async fn bounded_output(
    mut command: Command,
    timeout: Duration,
    limit: usize,
) -> Result<Output> {
    let mut child = command
        .spawn()
        .map_err(|_| Error::unavailable("Unable to start the requested executable."))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let operation = async {
        let (stdout, stderr, status) = tokio::try_join!(
            read_bounded(stdout, limit),
            read_bounded(stderr, limit),
            async { child.wait().await.map_err(Error::from) }
        )?;
        Ok(Output {
            success: status.success(),
            exit_code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    };
    match tokio::time::timeout(timeout, operation).await {
        Ok(Ok(output)) => Ok(output),
        result => {
            let _ = child.kill().await;
            match result {
                Ok(Err(error)) => Err(error),
                _ => Err(Error::gateway_timeout("The executable timed out.")),
            }
        }
    }
}

pub async fn read_bounded(reader: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > limit {
        return Err(Error::bad_gateway(
            "Executable output exceeded the supported limit.",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_reads_stop_after_the_first_excess_byte() {
        let mut reader = std::io::Cursor::new(vec![b'x'; 100]);
        let error = read_bounded(&mut reader, 8).await.unwrap_err();
        assert_eq!(reader.position(), 9);
        assert_eq!(error.status, 502);
        assert_eq!(
            error.message,
            "Executable output exceeded the supported limit."
        );

        let mut reader = std::io::Cursor::new(vec![b'x'; 8]);
        assert_eq!(read_bounded(&mut reader, 8).await.unwrap(), vec![b'x'; 8]);
    }

    #[tokio::test]
    async fn spawned_processes_never_receive_storage_credentials() {
        let env = Environment::from([
            ("AWS_SECRET_ACCESS_KEY".into(), "secret".into()),
            ("ARCHIVE_S3_BUCKET".into(), "bucket".into()),
            ("STORAGE_S3_BUCKET".into(), "bucket".into()),
            ("KEPT".into(), "visible".into()),
        ]);
        let output = command("env", &[], &env, None).output().await.unwrap();
        let printed = String::from_utf8(output.stdout).unwrap();
        assert!(printed.contains("KEPT=visible"));
        assert!(!printed.contains("AWS_"), "{printed}");
        assert!(!printed.contains("ARCHIVE_"), "{printed}");
        assert!(!printed.contains("STORAGE_S3_"), "{printed}");
    }
}
