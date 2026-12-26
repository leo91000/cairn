//! Local stream endpoints addressed by a filesystem path, over named pipes.
//!
//! The pipe name is a digest of the path, so both sides derive it from the same
//! private location. Its access list admits only LocalSystem, administrators and
//! the account that created it, and remote clients are rejected. A marker file at
//! the path keeps the lifetime that callers expect from a socket file.
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, PipeMode, ServerOptions,
    },
    sync::Mutex,
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_BUSY, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    },
};

/// A protected list with full access for LocalSystem, administrators and the
/// creator, and nothing for anyone else.
const PRIVATE: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)";
const CONNECT_LIMIT: Duration = Duration::from_secs(5);

/// The pipe that stands for a socket path.
pub(crate) fn pipe_name(path: &Path) -> OsString {
    let normalized = path.to_string_lossy().replace('/', "\\").to_lowercase();
    let digest = hex::encode(Sha256::digest(normalized.as_bytes()));
    format!(r"\\.\pipe\cairn-{digest}").into()
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn private() -> io::Result<Self> {
        let text = super::wide(PRIVATE.as_ref());
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: the text is NUL-terminated and the output pointer is valid.
        super::check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                std::ptr::null_mut(),
            )
        })?;
        Ok(Self(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the conversion function allocated it with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

fn server(name: &OsString, first: bool) -> io::Result<NamedPipeServer> {
    let descriptor = Descriptor::private()?;
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .pipe_mode(PipeMode::Byte);
    // SAFETY: the attributes and their descriptor outlive the call.
    unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast()) }
}

pub(crate) struct UnixListener {
    name: OsString,
    marker: PathBuf,
    /// The instance the next client connects to. A client never finds the name
    /// absent, because its successor is created before this one is handed over.
    next: Mutex<NamedPipeServer>,
}

impl UnixListener {
    pub(crate) fn bind(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let name = pipe_name(path);
        // Fails when another process already owns this name.
        let next = server(&name, true)?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        Ok(Self {
            name,
            marker: path.into(),
            next: Mutex::new(next),
        })
    }

    pub(crate) async fn accept(&self) -> io::Result<(UnixStream, ())> {
        let mut next = self.next.lock().await;
        next.connect().await?;
        let successor = server(&self.name, false)?;
        let connected = std::mem::replace(&mut *next, successor);
        Ok((UnixStream::Server(connected), ()))
    }
}

impl Drop for UnixListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.marker);
    }
}

impl axum::serve::Listener for UnixListener {
    type Io = UnixStream;

    type Addr = ();

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match Self::accept(self).await {
                Ok(connection) => return connection,
                Err(error) => {
                    tracing::warn!(%error, "Local endpoint could not accept a connection");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(())
    }
}

pub enum UnixStream {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}

pub mod unix {
    pub type OwnedReadHalf = tokio::io::ReadHalf<super::UnixStream>;

    pub type OwnedWriteHalf = tokio::io::WriteHalf<super::UnixStream>;
}

impl UnixStream {
    pub async fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::connect_name(&pipe_name(path.as_ref())).await
    }

    pub async fn connect_name(name: &OsString) -> io::Result<Self> {
        let deadline = tokio::time::Instant::now() + CONNECT_LIMIT;
        loop {
            match ClientOptions::new().open(name) {
                Ok(client) => return Ok(Self::Client(client)),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && tokio::time::Instant::now() < deadline => {}
                Err(error) => return Err(error),
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub fn into_split(self) -> (unix::OwnedReadHalf, unix::OwnedWriteHalf) {
        tokio::io::split(self)
    }

    pub fn split(
        &mut self,
    ) -> (
        tokio::io::ReadHalf<&mut Self>,
        tokio::io::WriteHalf<&mut Self>,
    ) {
        tokio::io::split(self)
    }
}

/// A pipe has no half-close: ending the write side disconnects a server, while a
/// client keeps the connection until it is dropped.
fn closed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::NotConnected
    )
}

impl AsyncRead for UnixStream {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let result = match self.get_mut() {
            Self::Server(pipe) => Pin::new(pipe).poll_read(context, buffer),
            Self::Client(pipe) => Pin::new(pipe).poll_read(context, buffer),
        };
        match result {
            // The peer closed its handle, which a socket reports as EOF.
            Poll::Ready(Err(error)) if closed(&error) => Poll::Ready(Ok(())),
            result => result,
        }
    }
}

impl AsyncWrite for UnixStream {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Server(pipe) => Pin::new(pipe).poll_write(context, bytes),
            Self::Client(pipe) => Pin::new(pipe).poll_write(context, bytes),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Server(pipe) => Pin::new(pipe).poll_flush(context),
            Self::Client(pipe) => Pin::new(pipe).poll_flush(context),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(context)
    }
}

pub(crate) trait LocalSocket {
    fn local_socket(self, path: &Path) -> Self;
}

impl LocalSocket for reqwest::ClientBuilder {
    fn local_socket(self, path: &Path) -> Self {
        self.windows_named_pipe(pipe_name(path))
    }
}

/// Only the access list of the pipe decides who can connect. There is no peer
/// account to compare on Windows.
pub(crate) fn same_owner(_stream: &UnixStream) -> io::Result<bool> {
    Ok(true)
}
