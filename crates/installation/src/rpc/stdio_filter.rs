use super::{BufReader, Error, ReadFailure, Result, read_frame_with_limit};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    process::Command,
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

async fn write_message(writer: &mut (impl AsyncWrite + Unpin), message: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

fn message(bytes: &[u8]) -> Result<Value> {
    let value: Value = serde_json::from_slice(bytes)?;
    if !value.is_object() {
        return Err(Error::bad(
            "MCP stdio requires individual JSON-RPC messages.",
        ));
    }
    Ok(value)
}

fn transport_error(error: ReadFailure) -> Error {
    match error {
        ReadFailure::FrameLimit => {
            Error::bad_gateway("MCP frame exceeded the Claude stream limit.")
        }
        error => error.into_error(true),
    }
}

#[cfg(unix)]
use inherited::{inherited_input, inherited_output};

/// Windows reads standard input on a blocking thread, whatever its type.
#[cfg(windows)]
#[expect(clippy::unnecessary_wraps, reason = "Linux has to inspect the file")]
fn inherited_input() -> Result<Box<dyn tokio::io::AsyncRead + Unpin + Send>> {
    Ok(Box::new(tokio::io::stdin()))
}

#[cfg(windows)]
#[expect(clippy::unnecessary_wraps, reason = "Linux has to inspect the file")]
fn inherited_output() -> Result<Box<dyn AsyncWrite + Unpin + Send>> {
    Ok(Box::new(tokio::io::stdout()))
}

#[cfg(unix)]
mod inherited {
    use crate::error::Result;
    use std::{
        fs::File,
        os::{
            fd::{AsFd, OwnedFd},
            unix::fs::FileTypeExt,
        },
    };
    use tokio::{
        io::{AsyncRead, AsyncWrite},
        net::{
            UnixStream,
            unix::pipe::{Receiver, Sender},
        },
    };

    fn socket(file: File) -> Result<UnixStream> {
        let stream = std::os::unix::net::UnixStream::from(OwnedFd::from(file));
        stream.set_nonblocking(true)?;
        Ok(UnixStream::from_std(stream)?)
    }

    pub(super) fn inherited_input() -> Result<Box<dyn AsyncRead + Unpin + Send>> {
        let file = File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
        if file.metadata()?.file_type().is_socket() {
            return Ok(Box::new(socket(file)?));
        }
        Ok(Box::new(Receiver::from_file(file)?))
    }

    pub(super) fn inherited_output() -> Result<Box<dyn AsyncWrite + Unpin + Send>> {
        let file = File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
        if file.metadata()?.file_type().is_socket() {
            return Ok(Box::new(socket(file)?));
        }
        Ok(Box::new(Sender::from_file(file)?))
    }
}

/// Run a command MCP in the caller's environment while enforcing its saved live tool allowlist.
pub async fn serve_filtered_mcp(
    selection: &Path,
    executable: &str,
    args: &[String],
    stop: CancellationToken,
) -> Result<i32> {
    let allowed: HashSet<String> = serde_json::from_slice(&tokio::fs::read(selection).await?)?;
    let input = inherited_input()?;
    let replies = Mutex::new(inherited_output()?);
    let mut child = Command::new(executable)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let upstream = child.stdin.take().expect("piped MCP input");
    let output = child.stdout.take().expect("piped MCP output");
    let pending_lists = Mutex::new(HashSet::new());
    let frame_limit = Some(crate::coding_agent::claude_process::MAX_LINE);

    let requests = async {
        let mut upstream = upstream;
        let mut reader = BufReader::new(input);
        let mut frame = Vec::new();
        loop {
            match read_frame_with_limit(&mut reader, &mut frame, frame_limit).await {
                Ok(()) => {}
                Err(ReadFailure::Eof) => return Ok::<(), Error>(()),
                Err(error) => return Err(transport_error(error)),
            }
            let request = message(&frame)?;
            match request["method"].as_str() {
                Some("tools/list") => {
                    if let Some(id) = request.get("id") {
                        let mut pending = pending_lists.lock().await;
                        if pending.len() >= 128 {
                            return Err(Error::bad("Too many pending MCP tool listings."));
                        }
                        pending.insert(id.to_string());
                    }
                }
                Some("tools/call")
                    if !request["params"]["name"]
                        .as_str()
                        .is_some_and(|name| allowed.contains(name)) =>
                {
                    if let Some(id) = request.get("id") {
                        let denial = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32602, "message": "This MCP tool is not enabled." },
                        });
                        write_message(&mut *replies.lock().await, &denial).await?;
                    }
                    continue;
                }
                _ => {}
            }
            upstream.write_all(&frame).await?;
            upstream.flush().await?;
        }
    };
    let responses = async {
        let mut reader = BufReader::new(output);
        let mut frame = Vec::new();
        loop {
            match read_frame_with_limit(&mut reader, &mut frame, frame_limit).await {
                Ok(()) => {}
                Err(ReadFailure::Eof) => return Ok::<(), Error>(()),
                Err(error) => return Err(transport_error(error)),
            }
            let mut response = message(&frame)?;
            if response.get("method").is_none()
                && let Some(id) = response.get("id")
                && pending_lists.lock().await.remove(&id.to_string())
                && let Some(tools) = response
                    .get_mut("result")
                    .and_then(|result| result.get_mut("tools"))
                    .and_then(Value::as_array_mut)
            {
                tools.retain(|tool| {
                    tool["name"]
                        .as_str()
                        .is_some_and(|name| allowed.contains(name))
                });
            }
            write_message(&mut *replies.lock().await, &response).await?;
        }
    };
    tokio::pin!(responses, requests);
    tokio::select! {
        () = stop.cancelled() => return Ok(0),
        result = &mut responses => result?,
        result = &mut requests => {
            result?;
            tokio::select! {
                () = stop.cancelled() => return Ok(0),
                result = &mut responses => result?,
            }
        }
    }
    let status = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
    match status {
        Ok(status) => Ok(status?.code().unwrap_or(1)),
        Err(_) => Ok(1),
    }
}
