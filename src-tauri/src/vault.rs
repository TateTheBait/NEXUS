//! Secrets live in Windows Credential Manager (generic credentials, per user),
//! never in SQLite, logs or error messages.
//!
//! Targets are `NEXUS:<purpose>:<id>`, e.g. `NEXUS:sftp-password:7`, so they
//! are recognisable in Control Panel → Credential Manager → Windows Credentials.

use crate::error::{ErrorKind, NexusError, NexusResult};

pub fn target(purpose: &str, id: &str) -> String {
    format!("NEXUS:{purpose}:{id}")
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn fail(op: &str) -> NexusError {
        // Only the Win32 error code goes into the detail; never the secret or its target contents.
        let code = unsafe { GetLastError() };
        NexusError::new(ErrorKind::Internal, "Windows Credential Manager refused the request.")
            .with_detail(format!("{op} failed with Win32 error {code}"))
            .op("credential_store")
            .hint("Check that Credential Manager is available for your Windows account.")
    }

    pub fn store(target: &str, user: &str, secret: &str) -> NexusResult<()> {
        let mut t = wide(target);
        let mut u = wide(user);
        let mut comment = wide("Saved by NEXUS. Delete the connection in NEXUS to remove it.");
        let mut blob = secret.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: t.as_mut_ptr(),
            Comment: comment.as_mut_ptr(),
            LastWritten: unsafe { std::mem::zeroed() },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: null_mut(),
            TargetAlias: null_mut(),
            UserName: u.as_mut_ptr(),
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        blob.iter_mut().for_each(|b| *b = 0);
        if ok == 0 {
            return Err(fail("CredWriteW"));
        }
        Ok(())
    }

    pub fn load(target: &str) -> NexusResult<Option<String>> {
        let t = wide(target);
        let mut p: *mut CREDENTIALW = null_mut();
        let ok = unsafe { CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) };
        if ok == 0 {
            if unsafe { GetLastError() } == ERROR_NOT_FOUND {
                return Ok(None);
            }
            return Err(fail("CredReadW"));
        }
        let secret = unsafe {
            let c = &*p;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            let s = String::from_utf8_lossy(bytes).into_owned();
            CredFree(p as *const _);
            s
        };
        Ok(Some(secret))
    }

    pub fn delete(target: &str) -> NexusResult<()> {
        let t = wide(target);
        let ok = unsafe { CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 && unsafe { GetLastError() } != ERROR_NOT_FOUND {
            return Err(fail("CredDeleteW"));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn store(_: &str, _: &str, _: &str) -> NexusResult<()> {
        Err(NexusError::new(ErrorKind::Unsupported, "Saving passwords is only implemented for Windows Credential Manager."))
    }
    pub fn load(_: &str) -> NexusResult<Option<String>> {
        Ok(None)
    }
    pub fn delete(_: &str) -> NexusResult<()> {
        Ok(())
    }
}

/// Windows keeps at most 2,560 bytes in one credential; a cloud sign-in can be longer. What
/// doesn't fit goes on in `<target>:2`, `<target>:3` and so on.
const MOST: usize = 2_400;

fn part(target: &str, n: usize) -> String {
    if n == 1 {
        target.into()
    } else {
        format!("{target}:{n}")
    }
}

fn split(secret: &str) -> Vec<&str> {
    let (mut parts, mut rest) = (vec![], secret);
    while rest.len() > MOST {
        let at = (0..=MOST).rev().find(|i| rest.is_char_boundary(*i)).unwrap_or(0);
        let (a, b) = rest.split_at(at);
        parts.push(a);
        rest = b;
    }
    parts.push(rest);
    parts
}

pub fn store(target: &str, user: &str, secret: &str) -> NexusResult<()> {
    let parts = split(secret);
    for (i, p) in parts.iter().enumerate() {
        imp::store(&part(target, i + 1), user, p)?;
    }
    delete_from(target, parts.len() + 1)
}

pub fn load(target: &str) -> NexusResult<Option<String>> {
    let Some(mut all) = imp::load(target)? else { return Ok(None) };
    let mut n = 2;
    while let Some(more) = imp::load(&part(target, n))? {
        all.push_str(&more);
        n += 1;
    }
    Ok(Some(all))
}

pub fn delete(target: &str) -> NexusResult<()> {
    delete_from(target, 1)
}

fn delete_from(target: &str, mut n: usize) -> NexusResult<()> {
    loop {
        if n > 1 && imp::load(&part(target, n))?.is_none() {
            return Ok(());
        }
        imp::delete(&part(target, n))?;
        n += 1;
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn long_secrets_are_split() {
        assert_eq!(split("short"), ["short"]);
        let long = "ü".repeat(3000);
        let parts = split(&long);
        assert!(parts.len() == 3 && parts.iter().all(|p| p.len() <= MOST) && parts.concat() == long);
    }

    /// Real round trip through the user's Credential Manager; cleans up after itself.
    /// Ignored by default because sandboxed shells (CI, agent sandboxes) have no
    /// credential vault — Windows answers ERROR_NOT_ENOUGH_MEMORY (8) even to cmdkey.
    /// Run it from a normal signed-in terminal: `cargo test -- --ignored vault`.
    #[test]
    #[ignore = "needs a signed-in Windows session with Credential Manager"]
    fn store_load_delete_round_trip() {
        let t = target("test", &format!("{}", std::process::id()));
        store(&t, "nexus-test", "s3cret ✓").unwrap();
        assert_eq!(load(&t).unwrap().as_deref(), Some("s3cret ✓"));
        store(&t, "nexus-test", "changed").unwrap();
        assert_eq!(load(&t).unwrap().as_deref(), Some("changed"));
        let long = "x".repeat(6000);
        store(&t, "nexus-test", &long).unwrap();
        assert_eq!(load(&t).unwrap(), Some(long));
        store(&t, "nexus-test", "short").unwrap();
        assert_eq!(load(&t).unwrap().as_deref(), Some("short"));
        delete(&t).unwrap();
        assert_eq!(load(&t).unwrap(), None);
        delete(&t).unwrap(); // deleting a missing credential is not an error
    }
}
