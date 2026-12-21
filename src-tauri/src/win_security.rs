//! Windows file permissions (read-only view) and attributes (read-only,
//! hidden) for items on this PC and SMB shares.
//!
//! Permissions are shown, never changed: editing ACLs well needs the full
//! Windows security editor, and a mistake can lock the user out. NEXUS points
//! to Explorer's Security tab for that.

#[cfg(not(windows))]
use crate::error::ErrorKind;
use crate::error::{NexusError, NexusResult};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccessEntry {
    /// DOMAIN\name, or the SID when the account can't be looked up.
    pub account: String,
    pub allow: bool,
    /// "Full control", "Modify", "Read & execute", "Read", "Write", or "Special".
    pub rights: String,
    pub inherited: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WinPermissions {
    pub owner: Option<String>,
    pub entries: Vec<AccessEntry>,
    /// No DACL at all: everyone has full access.
    pub unrestricted: bool,
}

/// Name the standard combinations the way Explorer's Security tab does.
pub fn rights_label(mask: u32) -> &'static str {
    const GENERIC_ALL: u32 = 0x1000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_EXECUTE: u32 = 0x2000_0000;
    const FULL: u32 = 0x001F_01FF;
    const MODIFY: u32 = 0x0013_01BF;
    const READ_EXECUTE: u32 = 0x0012_00A9;
    const READ: u32 = 0x0012_0089;
    const WRITE: u32 = 0x0000_0116;
    let m = mask & 0xF01F_01FF;
    if m & GENERIC_ALL != 0 || m & FULL == FULL {
        "Full control"
    } else if m & MODIFY == MODIFY || (m & GENERIC_WRITE != 0 && m & GENERIC_READ != 0 && m & GENERIC_EXECUTE != 0) {
        "Modify"
    } else if m & READ_EXECUTE == READ_EXECUTE || (m & GENERIC_READ != 0 && m & GENERIC_EXECUTE != 0) {
        "Read & execute"
    } else if m & READ == READ || m == GENERIC_READ {
        "Read"
    } else if m & WRITE == WRITE || m == GENERIC_WRITE {
        "Write"
    } else {
        "Special"
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        AclSizeInformation, GetAce, GetAclInformation, LookupAccountSidW, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, INHERITED_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };
    use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, INVALID_FILE_ATTRIBUTES};

    const ALLOWED: u8 = 0;
    const DENIED: u8 = 1;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// DOMAIN\name for a SID, or its S-1-… string.
    unsafe fn account(sid: PSID) -> String {
        let (mut name, mut domain) = ([0u16; 256], [0u16; 256]);
        let (mut nl, mut dl, mut use_) = (name.len() as u32, domain.len() as u32, 0i32);
        if LookupAccountSidW(std::ptr::null(), sid, name.as_mut_ptr(), &mut nl, domain.as_mut_ptr(), &mut dl, &mut use_) != 0 {
            let (n, d) = (from_wide(&name), from_wide(&domain));
            return if d.is_empty() { n } else { format!("{d}\\{n}") };
        }
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut s) != 0 && !s.is_null() {
            let len = (0..).take_while(|&i| *s.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
            LocalFree(s as _);
            return out;
        }
        "Unknown account".into()
    }

    pub fn permissions(path: &str) -> NexusResult<WinPermissions> {
        let w = wide(path);
        let (mut owner, mut dacl, mut sd): (PSID, *mut ACL, PSECURITY_DESCRIPTOR) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: out-pointers are valid; `sd` owns the returned memory and is freed below.
        let rc = unsafe { GetNamedSecurityInfoW(w.as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &mut owner, std::ptr::null_mut(), &mut dacl, std::ptr::null_mut(), &mut sd) };
        if rc != ERROR_SUCCESS {
            let e = std::io::Error::from_raw_os_error(rc as i32);
            return Err(NexusError::from_io(&e, path).op("permissions"));
        }
        let mut out = WinPermissions { owner: None, entries: vec![], unrestricted: dacl.is_null() };
        unsafe {
            if !owner.is_null() {
                out.owner = Some(account(owner));
            }
            if !dacl.is_null() {
                let mut info = ACL_SIZE_INFORMATION { AceCount: 0, AclBytesInUse: 0, AclBytesFree: 0 };
                if GetAclInformation(dacl, &mut info as *mut _ as *mut _, std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32, AclSizeInformation) != 0 {
                    for i in 0..info.AceCount.min(256) {
                        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
                        if GetAce(dacl, i, &mut ace) == 0 || ace.is_null() {
                            continue;
                        }
                        let h = *(ace as *const ACE_HEADER);
                        // Allowed and denied ACEs share one layout; object and callback ACEs are skipped.
                        if h.AceType != ALLOWED && h.AceType != DENIED {
                            continue;
                        }
                        let a = ace as *const ACCESS_ALLOWED_ACE;
                        let sid = std::ptr::addr_of!((*a).SidStart) as PSID;
                        out.entries.push(AccessEntry { account: account(sid), allow: h.AceType == ALLOWED, rights: rights_label((*a).Mask).into(), inherited: (h.AceFlags as u32) & INHERITED_ACE != 0 });
                    }
                }
            }
            LocalFree(sd as _);
        }
        Ok(out)
    }

    pub fn attributes(path: &str) -> NexusResult<u32> {
        let w = wide(path);
        // SAFETY: NUL-terminated path.
        let a = unsafe { GetFileAttributesW(w.as_ptr()) };
        if a == INVALID_FILE_ATTRIBUTES {
            return Err(NexusError::from_io(&std::io::Error::last_os_error(), path).op("attributes"));
        }
        Ok(a)
    }

    pub fn set_flags(path: &str, readonly: Option<bool>, hidden: Option<bool>) -> NexusResult<(bool, bool)> {
        let mut a = attributes(path)?;
        let flip = |a: &mut u32, bit: u32, on: Option<bool>| {
            if let Some(on) = on {
                if on {
                    *a |= bit
                } else {
                    *a &= !bit
                }
            }
        };
        flip(&mut a, FILE_ATTRIBUTE_READONLY, readonly);
        flip(&mut a, FILE_ATTRIBUTE_HIDDEN, hidden);
        // Only these two bits may change; the rest are passed back as they were.
        let w = wide(path);
        if unsafe { SetFileAttributesW(w.as_ptr(), a) } == 0 {
            return Err(NexusError::from_io(&std::io::Error::last_os_error(), path).op("attributes"));
        }
        let after = attributes(path)?;
        Ok((after & FILE_ATTRIBUTE_READONLY != 0, after & FILE_ATTRIBUTE_HIDDEN != 0))
    }
}

#[cfg(windows)]
pub use imp::permissions;

/// Set the read-only and/or hidden attribute; returns both as they are afterwards.
#[cfg(windows)]
pub fn set_attributes(path: &str, readonly: Option<bool>, hidden: Option<bool>) -> NexusResult<(bool, bool)> {
    imp::set_flags(path, readonly, hidden)
}

#[cfg(not(windows))]
pub fn permissions(_: &str) -> NexusResult<WinPermissions> {
    Err(NexusError::new(ErrorKind::Unsupported, "Windows permissions are only available on Windows.").op("permissions"))
}

#[cfg(not(windows))]
pub fn set_attributes(_: &str, _: Option<bool>, _: Option<bool>) -> NexusResult<(bool, bool)> {
    Err(NexusError::new(ErrorKind::Unsupported, "File attributes are only available on Windows.").op("attributes"))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn labels_standard_rights() {
        assert_eq!(rights_label(0x001F_01FF), "Full control");
        assert_eq!(rights_label(0x1000_0000), "Full control");
        assert_eq!(rights_label(0x0013_01BF), "Modify");
        assert_eq!(rights_label(0x0012_00A9), "Read & execute");
        assert_eq!(rights_label(0x0012_0089), "Read");
        assert_eq!(rights_label(0x0000_0116), "Write");
        assert_eq!(rights_label(0x0000_0001), "Special");
    }

    #[test]
    fn reads_permissions_of_a_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.txt");
        std::fs::write(&f, b"x").unwrap();
        let p = permissions(&f.to_string_lossy()).unwrap();
        assert!(p.owner.is_some(), "{p:?}");
        assert!(!p.entries.is_empty(), "a temp file has inherited entries: {p:?}");
        assert!(p.entries.iter().any(|e| e.allow && e.rights == "Full control"), "{p:?}");
    }

    #[test]
    fn toggles_read_only_and_hidden() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.txt");
        std::fs::write(&f, b"x").unwrap();
        let p = f.to_string_lossy().into_owned();
        assert_eq!(set_attributes(&p, Some(true), None).unwrap(), (true, false));
        assert!(std::fs::metadata(&f).unwrap().permissions().readonly());
        assert_eq!(set_attributes(&p, None, Some(true)).unwrap(), (true, true));
        assert_eq!(set_attributes(&p, Some(false), Some(false)).unwrap(), (false, false));
        assert!(set_attributes(&d.path().join("missing").to_string_lossy(), Some(true), None).is_err());
    }
}
