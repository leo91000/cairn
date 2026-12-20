use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Clone, Debug)]
pub struct Error {
    pub status: u16,
    pub message: String,
    pub oauth: Option<String>,
    pub code: Option<String>,
    /// Internal evidence from a revision guard, never supplied by a remote peer.
    pub(crate) stale_agent_revision: bool,
    /// True when no OAuth scope step-up can lift this refusal (e.g. human-only or wrong tool).
    pub(crate) unliftable_by_scope: bool,
    /// Measured at native startup. Keep the canonical refusal string stable
    /// so that an older runner can still recognize a safe retry.
    pub disk_shortfall_bytes: Option<u64>,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) const NATIVE_DISK_IO_FAILURE: &str = "native_disk_io_failure";

impl Error {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            oauth: None,
            code: None,
            stale_agent_revision: false,
            unliftable_by_scope: false,
            disk_shortfall_bytes: None,
        }
    }

    pub(crate) fn with_stale_agent_revision(mut self) -> Self {
        self.stale_agent_revision = true;
        self
    }

    pub(crate) fn unliftable(mut self) -> Self {
        self.unliftable_by_scope = true;
        self
    }

    pub fn coded(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        let mut error = Self::new(status, message);
        error.code = Some(code.into());
        error
    }

    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(400, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(401, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(403, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, message)
    }

    pub fn method_not_allowed(message: impl Into<String>) -> Self {
        Self::new(405, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(408, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(409, message)
    }

    pub fn too_large(message: impl Into<String>) -> Self {
        Self::new(413, message)
    }

    pub fn too_many_requests(message: impl Into<String>) -> Self {
        Self::new(429, message)
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(502, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(503, message)
    }

    pub fn gateway_timeout(message: impl Into<String>) -> Self {
        Self::new(504, message)
    }

    pub const fn is_unauthorized(&self) -> bool {
        self.status == 401
    }

    pub const fn is_not_found(&self) -> bool {
        self.status == 404
    }

    pub const fn is_conflict(&self) -> bool {
        self.status == 409
    }

    pub const fn is_unavailable(&self) -> bool {
        self.status == 503
    }

    pub const fn is_internal(&self) -> bool {
        self.status == 500
    }

    pub fn oauth(code: &str, message: &str) -> Self {
        Self {
            oauth: Some(code.into()),
            ..Self::bad(message)
        }
    }

    /// Keep filesystem diagnostics on the server, including for private run paths.
    pub(crate) fn io_at<'a>(
        operation: &'static str,
        path: &'a std::path::Path,
    ) -> impl FnOnce(std::io::Error) -> Self + 'a {
        move |error| {
            classify_io(Some(error.kind()))
                .unwrap_or_else(|| Self::internal(format_args!("{operation} {path:?}: {error}")))
        }
    }

    pub(crate) fn io_between<'a>(
        operation: &'static str,
        source: &'a std::path::Path,
        target: &'a std::path::Path,
    ) -> impl FnOnce(std::io::Error) -> Self + 'a {
        move |error| {
            classify_io(Some(error.kind())).unwrap_or_else(|| {
                Self::internal(format_args!(
                    "{operation} {source:?} to {target:?}: {error}"
                ))
            })
        }
    }

    pub fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!(error = %error, "backend operation failed");
        Self::new(500, "An internal error occurred. Check the server logs.")
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut body = match self.oauth {
            Some(code) => json!({ "error": code, "error_description": self.message }),
            None => json!({ "error": self.message }),
        };
        if let Some(bytes) = self.disk_shortfall_bytes {
            body["diskShortfallBytes"] = bytes.into();
        }
        if let Some(code) = self.code
            && let Some(body) = body.as_object_mut()
        {
            body.insert("code".into(), code.into());
        }
        (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(body),
        )
            .into_response()
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(code, _) = &e
            && code.code == rusqlite::ErrorCode::ConstraintViolation
        {
            return Self::conflict(
                "This operation conflicts with an existing record or active run.",
            );
        }
        Self::internal(e)
    }
}

fn native_io_error(kind: Option<std::io::ErrorKind>, native: bool) -> Option<Error> {
    use std::io::ErrorKind;

    if !native {
        return None;
    }
    let message = match kind {
        Some(ErrorKind::StorageFull) => "A native storage operation ran out of space (ENOSPC).",
        Some(ErrorKind::QuotaExceeded) => "A native storage operation reached its quota (EDQUOT).",
        _ => return None,
    };
    Some(Error::coded(409, NATIVE_DISK_IO_FAILURE, message))
}

fn classify_io(kind: Option<std::io::ErrorKind>) -> Option<Error> {
    let native = std::env::var_os(crate::run_output::NATIVE_ATTEMPT_ENV).is_some();
    native_io_error(kind, native)
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        classify_io(Some(error.kind())).unwrap_or_else(|| Self::internal(error))
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        classify_io(error.io_error_kind()).unwrap_or_else(|| Self::internal(error))
    }
}

pub fn required<T>(value: Option<T>, message: &str) -> Result<T> {
    value.ok_or_else(|| Error::not_found(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[test]
    fn native_disk_errno_survives_direct_and_serialized_writes_without_raw_diagnostics() {
        for (errno, code) in [(libc::ENOSPC, "ENOSPC"), (libc::EDQUOT, "EDQUOT")] {
            let error = std::io::Error::from_raw_os_error(errno);
            let native = native_io_error(Some(error.kind()), true).unwrap();
            assert_eq!(native.code.as_deref(), Some(NATIVE_DISK_IO_FAILURE));
            assert!(native.message.contains(code));
            assert!(native_io_error(Some(error.kind()), false).is_none());
            let wrapped = serde_json::Error::io(error);
            assert!(
                native_io_error(wrapped.io_error_kind(), true)
                    .unwrap()
                    .message
                    .contains(code)
            );
        }
    }

    #[tokio::test]
    async fn coded_errors_add_a_code_without_changing_legacy_error_bodies() {
        let legacy = Error::conflict("legacy conflict").into_response();
        let legacy_body = to_bytes(legacy.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&legacy_body).unwrap(),
            json!({ "error": "legacy conflict" })
        );

        let coded =
            Error::coded(409, "missing_native_journal", "journal unavailable").into_response();
        assert_eq!(coded.status(), StatusCode::CONFLICT);
        let coded_body = to_bytes(coded.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&coded_body).unwrap(),
            json!({
                "error": "journal unavailable",
                "code": "missing_native_journal"
            })
        );
    }
}
