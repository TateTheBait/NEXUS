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
    fn provider(self: Arc<Self>) -> Arc<dyn StorageProvider>;
    fn vfs(self: Arc<Self>) -> Arc<dyn Vfs>;
}

/// The protocols handled here. FTP and FTPS are one kind of place with two ways to get there.
pub fn handles(protocol: &str) -> bool {
    matches!(protocol, "webdav" | "ftp" | "ftps" | "s3")
}

/// Connect and sign in. Blocking.
pub fn open(p: &ConnectionProfile, secret: Option<&str>, steps: Option<&mut Vec<TestStep>>) -> Result<Arc<dyn Server>, OpenError> {
    match p.protocol.as_str() {
        "webdav" => crate::webdav::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
        "s3" => crate::s3::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
        _ => crate::ftp::open(p, secret, steps).map(|c| Arc::new(c) as Arc<dyn Server>),
    }
}
