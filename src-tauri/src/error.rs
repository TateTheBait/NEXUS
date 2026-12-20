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
    Io,
    Internal,
}

#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct NexusError {
    pub kind: ErrorKind,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl NexusError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), detail: None }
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
            K::PermissionDenied => (
                ErrorKind::PermissionDenied,
                format!("Windows denied access to \"{path}\". You may need different permissions to open it."),
            ),
            K::AlreadyExists => (ErrorKind::AlreadyExists, format!("\"{path}\" already exists.")),
            K::TimedOut => (ErrorKind::Timeout, format!("Timed out while accessing \"{path}\".")),
            K::InvalidInput | K::InvalidFilename => (ErrorKind::InvalidPath, format!("\"{path}\" is not a valid path.")),
            K::NotADirectory => (ErrorKind::InvalidPath, format!("\"{path}\" is not a folder.")),
            _ => match err.raw_os_error() {
                // ERROR_NOT_READY: drive has no media (card reader, optical drive)
                Some(21) => (ErrorKind::Unavailable, format!("The device for \"{path}\" is not ready. Insert media or reconnect it.")),
                // ERROR_BAD_NETPATH / ERROR_NETNAME_DELETED / ERROR_BAD_NET_NAME
                Some(53) | Some(64) | Some(67) => (
                    ErrorKind::Unavailable,
                    format!("The network location for \"{path}\" is unreachable."),
                ),
                _ => (ErrorKind::Io, format!("Could not access \"{path}\".")),
            },
        };
        Self { kind, message, detail: Some(err.to_string()) }
    }
}

pub type NexusResult<T> = Result<T, NexusError>;
