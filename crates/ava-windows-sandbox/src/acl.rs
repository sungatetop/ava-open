//! Windows ACL/DACL 操作：给指定路径追加 deny-read / deny-write ACE。

use anyhow::{anyhow, Result};
use std::path::Path;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    TRUSTEE_IS_NAME, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_APPEND_DATA, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_DAC,
    WRITE_OWNER,
};

const DENY_ACCESS: i32 = 3;
const GRANT_ACCESS: i32 = 2;

fn acl_api_result(path: &Path, operation: &str, code: u32) -> Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(anyhow!("{operation} failed for {}: {code}", path.display()))
    }
}

/// 给 `path` 追加针对 `account` 的 deny-write ACE。
pub fn add_deny_write_ace(path: &Path, account: &str) -> Result<()> {
    add_deny_ace(path, account, deny_write_mask())
}

/// 给 `path` 追加针对 `account` 的 deny-read ACE。
pub fn add_deny_read_ace(path: &Path, account: &str) -> Result<()> {
    add_deny_ace(path, account, deny_read_mask())
}

fn deny_write_mask() -> u32 {
    FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA | FILE_APPEND_DATA | DELETE | WRITE_DAC
        | WRITE_OWNER
}

fn deny_read_mask() -> u32 {
    windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ
        | windows_sys::Win32::Storage::FileSystem::FILE_EXECUTE
}

/// 给 `path` 追加针对 `account` 的 grant-write ACE（可写根授权）。
pub fn add_grant_write_ace(path: &Path, account: &str) -> Result<()> {
    add_ace(path, account, deny_write_mask(), GRANT_ACCESS)
}

fn add_deny_ace(path: &Path, account: &str, mask: u32) -> Result<()> {
    add_ace(path, account, mask, DENY_ACCESS)
}

fn add_ace(path: &Path, account: &str, mask: u32, mode: i32) -> Result<()> {
    let wpath = crate::winutil::to_wide(path);
    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            wpath.as_ptr(),
            1, // SE_FILE_OBJECT
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut p_dacl,
            std::ptr::null_mut(),
            &mut p_sd,
        )
    };
    acl_api_result(path, "GetNamedSecurityInfoW", code)?;

    let account_wide = crate::winutil::to_wide(account);
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: mode,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_NAME,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: account_wide.as_ptr() as *mut u16,
        },
    };
    let mut p_new_dacl: *mut ACL = std::ptr::null_mut();
    let code = unsafe { SetEntriesInAclW(1, &entry, p_dacl, &mut p_new_dacl) };
    if code != ERROR_SUCCESS {
        unsafe { local_free(p_sd) };
        return Err(anyhow!("SetEntriesInAclW failed: {code}"));
    }
    let code = unsafe {
        SetNamedSecurityInfoW(
            wpath.as_ptr(),
            1,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            p_new_dacl,
            std::ptr::null_mut(),
        )
    };
    unsafe { local_free(p_new_dacl as _) };
    unsafe { local_free(p_sd) };
    acl_api_result(path, "SetNamedSecurityInfoW", code)
}

unsafe fn local_free(p: *mut std::ffi::c_void) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
    unsafe { LocalFree(p) };
}

#[cfg(test)]
#[path = "acl_tests.rs"]
mod tests;
