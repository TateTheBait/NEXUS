//! Signing in with keys held by an SSH agent. NEXUS never sees the private
//! keys: the agent signs the server's challenge.
//!
//! Windows' built-in OpenSSH agent listens on a named pipe; Pageant (PuTTY)
//! is tried when that pipe doesn't exist.

use crate::error::{ErrorKind, NexusError};
use russh::keys::agent::client::{AgentClient, AgentStream};
use std::sync::Mutex;

/// The pipe the Windows OpenSSH Authentication Agent service listens on.
pub const OPENSSH_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

pub type Client = AgentClient<Box<dyn AgentStream + Send + Unpin + 'static>>;

/// Tests point this at their own agent; then Pageant is never tried.
static PIPE_OVERRIDE: Mutex<Option<String>> = Mutex::new(None);

#[cfg(test)]
pub fn set_pipe_for_tests(pipe: Option<String>) {
    *PIPE_OVERRIDE.lock().unwrap() = pipe;
}

pub fn unreachable(detail: Option<String>) -> NexusError {
    let e = NexusError::new(ErrorKind::AuthenticationFailed, "NEXUS couldn't reach an SSH agent.")
        .op("ssh_agent")
        .provider("sftp")
        .hint("Start Windows' \"OpenSSH Authentication Agent\" service (in Services, set it to Automatic and start it) and add your key with ssh-add, or start Pageant with your key loaded. Then try again.");
    match detail {
        Some(d) => e.with_detail(d),
        None => e,
    }
}

pub fn no_keys() -> NexusError {
    NexusError::new(ErrorKind::AuthenticationFailed, "The SSH agent is running but holds no keys.")
        .op("ssh_agent")
        .provider("sftp")
        .hint("Add your key to the agent (for example: ssh-add C:\\Users\\you\\.ssh\\id_ed25519), then try again.")
}

/// Connect to the agent. The second value, when set, says why the OpenSSH agent
/// wasn't used and Pageant was tried instead (Pageant only answers on first use).
pub async fn connect() -> Result<(Client, Option<String>), NexusError> {
    let over = PIPE_OVERRIDE.lock().unwrap().clone();
    let pipe = over.clone().unwrap_or_else(|| OPENSSH_PIPE.to_string());
    #[cfg(windows)]
    {
        match AgentClient::connect_named_pipe(&pipe).await {
            Ok(c) => return Ok((c.dynamic(), None)),
            Err(e) if over.is_some() => return Err(unreachable(Some(e.to_string()))),
            Err(pipe_err) => match AgentClient::connect_pageant().await {
                Ok(c) => return Ok((c.dynamic(), Some(format!("OpenSSH agent: {pipe_err}")))),
                Err(pageant_err) => return Err(unreachable(Some(format!("OpenSSH agent: {pipe_err}; Pageant: {pageant_err}")))),
            },
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pipe;
        match AgentClient::connect_env().await {
            Ok(c) => Ok((c.dynamic(), None)),
            Err(e) => Err(unreachable(Some(e.to_string()))),
        }
    }
}
