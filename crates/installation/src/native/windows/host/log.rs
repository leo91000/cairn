//! A bounded log. A service has no console, and its node writes to a pipe.
use std::{
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

const SIZE: u64 = 10 << 20;
const LINE: u64 = 16 << 10;

#[derive(Clone)]
pub(super) struct Log(Arc<Mutex<PathBuf>>);

impl Log {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self(Arc::new(Mutex::new(directory)))
    }

    /// Losing a log line never stops the service.
    pub(super) fn write(&self, message: &str) {
        let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let _ = self.append(format!("{time} {message}\n").as_bytes());
    }

    fn append(&self, line: &[u8]) -> std::io::Result<()> {
        let directory = self.0.lock().unwrap();
        std::fs::create_dir_all(&*directory)?;
        let path = directory.join("node.log");
        if path.metadata().is_ok_and(|file| file.len() >= SIZE) {
            std::fs::rename(&path, directory.join("node.previous.log"))?;
        }
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?
            .write_all(line)
    }

    /// Copies the diagnostics of a child process until it closes them.
    pub(super) fn follow(&self, output: tokio::process::ChildStderr) {
        let log = self.clone();
        tokio::spawn(async move {
            let mut output = tokio::io::BufReader::new(output);
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut output).take(LINE).read_until(b'\n', &mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if line.last() != Some(&b'\n') {
                            line.push(b'\n');
                        }
                        let _ = log.append(&line);
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_one_previous_file() {
        let root = tempfile::tempdir().unwrap();
        let log = Log::new(root.path().join("logs"));
        let current = root.path().join("logs").join("node.log");
        log.write("first");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&current)
            .unwrap();
        file.set_len(SIZE).unwrap();
        drop(file);

        log.write("second");
        let text = std::fs::read_to_string(&current).unwrap();
        assert!(text.ends_with(" second\n") && text.lines().count() == 1);
        let previous = root.path().join("logs").join("node.previous.log");
        assert_eq!(previous.metadata().unwrap().len(), SIZE);
    }
}
