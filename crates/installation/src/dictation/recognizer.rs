//! An operator-installed whisper.cpp CLI. Audio travels over stdin as WAV.
//! No URLs, shell, files, plugin environment or model downloads.
use super::{MAX_TEXT, unavailable, validate_pcm};
use crate::error::{Error, Result};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

static DECODER: Semaphore = Semaphore::const_new(1);

pub(super) struct Engine {
    program: PathBuf,
    model: PathBuf,
}

impl Engine {
    pub(super) fn configured() -> Option<Self> {
        let file = |name| {
            let path = PathBuf::from(std::env::var_os(name)?);
            (path.is_absolute() && path.is_file()).then_some(path)
        };
        Some(Self {
            program: file("CAIRN_WHISPER_CLI")?,
            model: file("CAIRN_WHISPER_MODEL")?,
        })
    }

    pub(super) async fn recognize(&self, pcm: &[u8]) -> Result<String> {
        validate_pcm(pcm)?;
        let _slot = DECODER
            .try_acquire()
            .map_err(|_| Error::conflict("French dictation is busy on this node. Try again."))?;
        tokio::time::timeout(Duration::from_secs(20), self.decode(pcm))
            .await
            .map_err(|_| unavailable())?
    }

    async fn decode(&self, pcm: &[u8]) -> Result<String> {
        let mut child = Command::new(&self.program)
            .env_clear()
            .args([
                "-l", "fr", "-t", "4", "-ng", "-np", "-nt", "-otxt", "-of", "-", "-f", "-", "-m",
            ])
            .arg(&self.model)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| unavailable())?;

        let mut input = child.stdin.take().ok_or_else(unavailable)?;
        let output = child.stdout.take().ok_or_else(unavailable)?;
        let mut bytes = Vec::new();
        let write = async move {
            input.write_all(&header(pcm.len() as u32)).await?;
            input.write_all(pcm).await
        };
        let mut bounded = output.take((MAX_TEXT + 1) as u64);
        tokio::try_join!(write, bounded.read_to_end(&mut bytes)).map_err(|_| unavailable())?;
        if bytes.len() > MAX_TEXT || !child.wait().await.is_ok_and(|status| status.success()) {
            return Err(unavailable());
        }
        super::transcript(&bytes)
    }
}

fn header(size: u32) -> Vec<u8> {
    [
        b"RIFF".as_slice(),
        &(36 + size).to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(), // PCM
        &1u16.to_le_bytes(), // mono
        &16_000u32.to_le_bytes(),
        &32_000u32.to_le_bytes(),
        &2u16.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &size.to_le_bytes(),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_has_one_pcm_channel_and_an_exact_sample_count() {
        let bytes = header(32_000);
        assert_eq!(bytes.len(), 44);
        assert_eq!(bytes[4..8], 32_036u32.to_le_bytes());
        assert_eq!(bytes[20..24], [1, 0, 1, 0]);
        assert_eq!(bytes[24..28], 16_000u32.to_le_bytes());
        assert_eq!(bytes[40..], 32_000u32.to_le_bytes());
    }
}
