//! Servers reached with one user name and password: WebDAV, FTP and S3. `SftpManager` treats
//! them alike; SFTP (keys, agents, host keys) and SMB (Windows' own sign-in) differ too much.

use crate::db::ConnectionProfile;
use crate::error::NexusError;
use crate::providers::StorageProvider;
use crate::sftp::session::TestStep;
use crate::transfer::vfs::Vfs;
use std::sync::Arc;

pub enum OpenError {
    /// Ask the user for the password; `rejected` if one was tried.
    NeedsSecret { rejected: bool },
    Failed(NexusError),
}

pub trait Server: Send + Sync {
    fn pid(&self) -> &str;
    /// The account's own folder, and the folder to show first.
    fn folders(&self) -> (String, String) {
        ("/".into(), "/".into())
    }
    /// Whose storage it is, if that is only known after signing in.
    fn account(&self) -> Option<&str> {
        None
    }
    /// For storage whose secret changes by itself: call `save` now and after every change.
    fn keep_secret(&self, _save: Box<dyn Fn(&str) + Send + Sync>) {}
    fn provider(self: Arc<Self>) -> Arc<dyn StorageProvider>;
    fn vfs(self: Arc<Self>) -> Arc<dyn Vfs>;
}

/// The protocols handled here. FTP and FTPS are one kind of place with two ways to get there.
pub fn handles(protocol: &str) -> bool {
    matches!(protocol, "webdav" | "ftp" | "ftps" | "s3") || in_browser(protocol)
}

/// Signed in to in the browser instead of with a password.
pub fn in_browser(protocol: &str) -> bool {
    crate::cloud::service(protocol).is_some()
}

/// Connect and sign in. Blocking.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<Arc<dyn Server>, OpenError> {
    if let Some(s) = crate::cloud::service(&p.protocol) {
        s.offered().map_err(OpenError::Failed)?;
    }
    match p.protocol.as_str() {
        "webdav" => crate::webdav::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
        "onedrive" => crate::onedrive::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
        "dropbox" => crate::dropbox::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
        "google_drive" => crate::google_drive::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
        "s3" => crate::s3::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
        _ => crate::ftp::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
    }
}
