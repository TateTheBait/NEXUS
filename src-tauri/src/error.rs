//! Typed error model shared across the frontend/backend boundary.
//!
//! Every error carries a machine-readable `kind`, a plain-language `message`
//! suitable for display, and an optional technical `detail`. Error values must
//! never contain credentials, private keys or tokens.

use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    NotFound,
    PermissionDenied,
    AlreadyExists,
    InvalidPath,
    PathTraversal,
    Unsupported,
    Unavailable,
    Timeout,
    UnknownProvider,
    /// Could not reach the server (DNS, refused, network down).
    ConnectionFailed,
    /// The server rejected the credentials.
    AuthenticationFailed,
    /// The server's host key is unknown, changed, or unsupported.
    HostKeyRejected,
    /// The connection for this location is closed; reconnect to continue.
    NotConnected,
    Io,
    /// The user stopped the operation.
    Cancelled,
    /// A password-protected archive needs its password (or the one given is wrong).
    PasswordRequired,
    Internal,
}

#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct NexusError {
    pub kind: ErrorKind,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The operation that failed, e.g. "rename", "copy".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Suggested next step for the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl NexusError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), detail: None, operation: None, provider: None, hint: None }
    }

    pub fn op(mut self, operation: &str) -> Self {
        self.operation = Some(operation.into());
        self
    }

    pub fn provider(mut self, provider: &str) -> Self {
        self.provider = Some(provider.into());
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Translate an OS I/O error into a user-facing explanation for `path`.
    pub fn from_io(err: &std::io::Error, path: &str) -> Self {
        use std::io::ErrorKind as K;
        let (kind, message) = match err.kind() {
            K::NotFound => (ErrorKind::NotFound, format!("\"{path}\" no longer exists or cannot be found.")),
            // Server paths (SFTP) start with "/": the server refused, not Windows.
            K::PermissionDenied if path.starts_with('/') => (ErrorKind::PermissionDenied, format!("The server denied access to \"{path}\". Your account may not have permission there.")),
            K::PermissionDenied => (
                ErrorKind::PermissionDenied,
                format!("Windows denied access to \"{path}\". You may need different permissions to open it."),
            ),
            K::DirectoryNotEmpty => (ErrorKind::Io, format!("\"{path}\" is not empty.")),
            K::StorageFull => (ErrorKind::Io, format!("There is not enough free space to write \"{path}\".")),
            K::ResourceBusy => (ErrorKind::Io, format!("\"{path}\" is in use by another program.")),
            K::AlreadyExists => (ErrorKind::AlreadyExists, format!("\"{path}\" already exists.")),
            K::TimedOut => (ErrorKind::Timeout, format!("Timed out while accessing \"{path}\".")),
            K::InvalidInput | K::InvalidFilename => (ErrorKind::InvalidPath, format!("\"{path}\" is not a valid path.")),
            K::NotADirectory => (ErrorKind::InvalidPath, format!("\"{path}\" is not a folder.")),
            _ => match err.raw_os_error() {
                // ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION
                Some(32) | Some(33) => (ErrorKind::Io, format!("\"{path}\" is in use by another program.")),
                // ERROR_DISK_FULL / ERROR_HANDLE_DISK_FULL
                Some(112) | Some(39) => (ErrorKind::Io, format!("There is not enough free space to write \"{path}\".")),
                // ERROR_NOT_READY: drive has no media (card reader, optical drive)
                Some(21) => (ErrorKind::Unavailable, format!("The device for \"{path}\" is not ready. Insert media or reconnect it.")),
                // ERROR_BAD_NETPATH / ERROR_NETNAME_DELETED / ERROR_BAD_NET_NAME
                Some(53) | Some(64) | Some(67) => (
                    ErrorKind::Unavailable,
                    format!("The network location for \"{path}\" is unreachable."),
                ),
                // Say what the system or server reported instead of a bare "could not access".
                _ => (ErrorKind::Io, format!("Could not access \"{path}\": {}.", err.to_string().trim_end_matches('.'))),
            },
        };
        let hint = match kind {
            ErrorKind::PermissionDenied => Some("Check the item's security settings, or close programs that may be using it.".to_string()),
            ErrorKind::Unavailable | ErrorKind::Timeout => Some("Reconnect the drive or check the network, then try again.".to_string()),
            _ => None,
        };
        Self { kind, message, detail: Some(err.to_string()), operation: None, provider: None, hint }
    }
}

pub type NexusResult<T> = Result<T, NexusError>;
