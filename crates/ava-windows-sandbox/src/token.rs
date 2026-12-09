//! Windows restricted-token：从当前进程 token 创建受限 token，绑定 capability SID。

use anyhow::{anyhow, ensure, Result};
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LUID};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, SetEntriesInAclW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, CopySid, CreateRestrictedToken, CreateWellKnownSid, GetTokenInformation,
    IsValidSid, LookupPrivilegeValueW, SetTokenInformation, ACL, SID_AND_ATTRIBUTES,
    TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenDefaultDacl, TokenGroups,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const DISABLE_MAX_PRIVILEGE: u32 = 0x01;
const LUA_TOKEN: u32 = 0x04;
const WRITE_RESTRICTED: u32 = 0x08;
const GENERIC_ALL: u32 = 0x1000_0000;
const WIN_WORLD_SID: i32 = 1;
const SE_GROUP_LOGON_ID: u32 = 0xC0000000;

#[repr(C)]
struct TokenDefaultDaclInfo {
    default_dacl: *mut ACL,
}

unsafe fn local_free(p: *mut c_void) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(hMem: *mut c_void) -> *mut c_void;
    }
    unsafe { LocalFree(p) };
}

/// 设置 permissive default DACL，让沙箱进程能创建 pipe/IPC 对象。
unsafe fn set_default_dacl(h_token: HANDLE, sids: &[*mut c_void]) -> Result<()> {
    if sids.is_empty() {
        return Ok(());
    }
    let entries: Vec<EXPLICIT_ACCESS_W> = sids
        .iter()
        .map(|sid| EXPLICIT_ACCESS_W {
            grfAccessPermissions: GENERIC_ALL,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: 0,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: 0,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: *sid as *mut u16,
            },
        })
        .collect();
    let mut p_new_dacl: *mut ACL = std::ptr::null_mut();
    let res = unsafe {
        SetEntriesInAclW(
            entries.len() as u32,
            entries.as_ptr(),
            std::ptr::null_mut(),
            &mut p_new_dacl,
        )
    };
    if res != windows_sys::Win32::Foundation::ERROR_SUCCESS {
        return Err(anyhow!("SetEntriesInAclW failed: {res}"));
    }
    let mut info = TokenDefaultDaclInfo {
        default_dacl: p_new_dacl,
    };
    let ok = unsafe {
        SetTokenInformation(
            h_token,
            TokenDefaultDacl,
            &mut info as *mut _ as *mut c_void,
            std::mem::size_of::<TokenDefaultDaclInfo>() as u32,
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if !p_new_dacl.is_null() {
            unsafe { local_free(p_new_dacl as *mut c_void) };
        }
        return Err(anyhow!("SetTokenInformation(TokenDefaultDacl) failed: {err}"));
    }
    if !p_new_dacl.is_null() {
        unsafe { local_free(p_new_dacl as *mut c_void) };
    }
    Ok(())
}

/// World SID（S-1-1-0）。
///
/// # Safety
/// 内部仅调用 `CreateWellKnownSid` 且以空缓冲探测尺寸，无前置条件；
/// 保留 `unsafe` 以表明该函数直接对接 Win32 SID API。
pub unsafe fn world_sid() -> Result<Vec<u8>> {
    let mut size: u32 = 0;
    unsafe {
        CreateWellKnownSid(WIN_WORLD_SID, std::ptr::null_mut(), std::ptr::null_mut(), &mut size);
    }
    let mut buf: Vec<u8> = vec![0u8; size as usize];
    let ok = unsafe {
        CreateWellKnownSid(
            WIN_WORLD_SID,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if ok == 0 {
        return Err(anyhow!("CreateWellKnownSid failed: {}", unsafe { GetLastError() }));
    }
    Ok(buf)
}

/// 拥有归属的 token 句柄，drop 时 `CloseHandle`。
pub struct OwnedToken(pub HANDLE);

impl Drop for OwnedToken {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// 拥有归属的 capability SID 指针，drop 时 `LocalFree`。
pub struct CapabilitySid {
    psid: *mut c_void,
}

impl CapabilitySid {
    /// 从 SID 字符串构造。
    pub fn from_string(sid: &str) -> Result<Self> {
        let psid = unsafe { convert_string_sid_to_sid(sid) }
            .ok_or_else(|| anyhow!("invalid capability SID string: {sid}"))?;
        Ok(Self { psid })
    }

    /// 裸 SID 指针（供 Windows API 调用）。
    pub fn as_ptr(&self) -> *mut c_void {
        self.psid
    }
}

impl Drop for CapabilitySid {
    fn drop(&mut self) {
        if !self.psid.is_null() {
            unsafe { local_free(self.psid) };
        }
    }
}

/// 字符串 SID → 裸 SID 指针，失败返回 `None`。
///
/// # Safety
/// `s` 必须是 NUL 结尾的 UTF-16 字符串。
pub unsafe fn convert_string_sid_to_sid(s: &str) -> Option<*mut c_void> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSidToSidW(StringSid: *const u16, Sid: *mut *mut c_void) -> i32;
    }
    let mut psid: *mut c_void = std::ptr::null_mut();
    let ok = unsafe { ConvertStringSidToSidW(crate::winutil::to_wide(s).as_ptr(), &mut psid) };
    if ok != 0 {
        Some(psid)
    } else {
        None
    }
}

/// 读取 token 的 groups（含 deny-only 属性）。
///
/// # Safety
/// `token` 必须是持有 `TOKEN_QUERY` 权限的合法句柄。
pub unsafe fn token_groups(token: HANDLE, max_bytes: u32) -> Result<Vec<TokenGroup>> {
    let mut needed = 0;
    unsafe { GetTokenInformation(token, TokenGroups, std::ptr::null_mut(), 0, &mut needed) };
    ensure!(needed > 0 && needed <= max_bytes, "invalid token group size");
    let mut buffer = vec![0u8; needed as usize];
    if unsafe { GetTokenInformation(token, TokenGroups, buffer.as_mut_ptr().cast(), needed, &mut needed) } == 0
    {
        return Err(anyhow!(
            "GetTokenInformation(TokenGroups) failed: {}",
            unsafe { GetLastError() }
        ));
    }
    ensure!(needed as usize <= buffer.len(), "invalid token group result size");
    decode_token_groups(&buffer[..needed as usize])
}

/// 拥有归属的 token group（SID 字节 + 属性位）。
#[derive(Debug, PartialEq, Eq)]
pub struct TokenGroup {
    pub sid: Vec<u8>,
    pub attributes: u32,
}

fn decode_token_groups(buffer: &[u8]) -> Result<Vec<TokenGroup>> {
    let offset = std::mem::offset_of!(TOKEN_GROUPS, Groups);
    let stride = std::mem::size_of::<SID_AND_ATTRIBUTES>();
    ensure!(buffer.len() >= offset, "truncated token group header");
    let count = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<u32>()) } as usize;
    ensure!(count <= (buffer.len() - offset) / stride, "truncated token groups");
    let mut groups = Vec::with_capacity(count);
    for index in 0..count {
        let entry = unsafe {
            std::ptr::read_unaligned(
                buffer.as_ptr().add(offset + index * stride).cast::<SID_AND_ATTRIBUTES>(),
            )
        };
        // 调用 SID API 前先做头部和每个 subauthority 的边界校验。
        let sid_offset = (entry.Sid as usize).wrapping_sub(buffer.as_ptr() as usize);
        ensure!(sid_offset <= buffer.len().saturating_sub(8), "invalid token group SID pointer");
        ensure!(buffer[sid_offset] == 1, "invalid token group SID revision");
        let sid_len = 8 + usize::from(buffer[sid_offset + 1]) * 4;
        ensure!(sid_len <= 68 && sid_len <= buffer.len() - sid_offset, "invalid token group SID size");
        ensure!(unsafe { IsValidSid(entry.Sid) } != 0, "invalid token group SID");
        let mut sid = vec![0u8; sid_len];
        ensure!(
            unsafe { CopySid(sid_len as u32, sid.as_mut_ptr().cast(), entry.Sid) } != 0,
            "invalid token group SID"
        );
        groups.push(TokenGroup {
            sid,
            attributes: entry.Attributes,
        });
    }
    Ok(groups)
}

/// 读取 token 的 logon SID。
///
/// # Safety
/// `h_token` 必须是合法 token 句柄。
pub unsafe fn get_logon_sid_bytes(h_token: HANDLE) -> Result<Vec<u8>> {
    unsafe fn scan_token_groups_for_logon(h: HANDLE) -> Option<Vec<u8>> {
        unsafe { token_groups(h, u32::MAX) }
            .ok()?
            .into_iter()
            .find(|group| group.attributes & SE_GROUP_LOGON_ID == SE_GROUP_LOGON_ID)
            .map(|group| group.sid)
    }

    if let Some(v) = unsafe { scan_token_groups_for_logon(h_token) } {
        return Ok(v);
    }

    #[repr(C)]
    struct TOKEN_LINKED_TOKEN {
        linked_token: HANDLE,
    }
    const TOKEN_LINKED_TOKEN_CLASS: i32 = 19; // TokenLinkedToken
    let mut ln_needed: u32 = 0;
    unsafe { GetTokenInformation(h_token, TOKEN_LINKED_TOKEN_CLASS, std::ptr::null_mut(), 0, &mut ln_needed) };
    if ln_needed >= std::mem::size_of::<TOKEN_LINKED_TOKEN>() as u32 {
        let mut ln_buf: Vec<u8> = vec![0u8; ln_needed as usize];
        let ok = unsafe {
            GetTokenInformation(h_token, TOKEN_LINKED_TOKEN_CLASS, ln_buf.as_mut_ptr().cast(), ln_needed, &mut ln_needed)
        };
        if ok != 0 {
            let lt: TOKEN_LINKED_TOKEN =
                unsafe { std::ptr::read_unaligned(ln_buf.as_ptr() as *const TOKEN_LINKED_TOKEN) };
            if !lt.linked_token.is_null() {
                let res = unsafe { scan_token_groups_for_logon(lt.linked_token) };
                unsafe { CloseHandle(lt.linked_token) };
                if let Some(v) = res {
                    return Ok(v);
                }
            }
        }
    }

    Err(anyhow!("Logon SID not present on token"))
}

unsafe fn enable_single_privilege(h_token: HANDLE, name: &str) -> Result<()> {
    let mut luid = LUID { LowPart: 0, HighPart: 0 };
    let ok = unsafe { LookupPrivilegeValueW(std::ptr::null(), crate::winutil::to_wide(name).as_ptr(), &mut luid) };
    if ok == 0 {
        return Err(anyhow!("LookupPrivilegeValueW failed: {}", unsafe { GetLastError() }));
    }
    let mut tp: TOKEN_PRIVILEGES = std::mem::zeroed();
    tp.PrivilegeCount = 1;
    tp.Privileges[0].Luid = luid;
    tp.Privileges[0].Attributes = 0x00000002; // SE_PRIVILEGE_ENABLED
    let ok2 = unsafe { AdjustTokenPrivileges(h_token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok2 == 0 {
        return Err(anyhow!("AdjustTokenPrivileges failed: {}", unsafe { GetLastError() }));
    }
    let err = unsafe { GetLastError() };
    if err != 0 {
        return Err(anyhow!("AdjustTokenPrivileges error {err}"));
    }
    Ok(())
}

/// 获取当前进程 token，用于 restriction（调用方负责 CloseHandle）。
///
/// # Safety
/// 返回的 token 句柄由调用方关闭。
pub unsafe fn get_current_token_for_restriction() -> Result<HANDLE> {
    let desired = TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ASSIGN_PRIMARY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID
        | TOKEN_ADJUST_PRIVILEGES;
    let mut h: HANDLE = std::ptr::null_mut();
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            ProcessHandle: HANDLE,
            DesiredAccess: u32,
            TokenHandle: *mut HANDLE,
        ) -> i32;
    }
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), desired, &mut h) };
    if ok == 0 {
        return Err(anyhow!("OpenProcessToken failed: {}", unsafe { GetLastError() }));
    }
    Ok(h)
}

/// 创建只含给定 capability SID 的 restricted token。
///
/// # Safety
/// 调用方负责关闭返回的 token 句柄；`base_token` 必须是合法 primary token。
pub unsafe fn create_readonly_token_with_caps_from(
    base_token: HANDLE,
    psid_capabilities: &[*mut c_void],
) -> Result<HANDLE> {
    unsafe { create_token_with_caps_from(base_token, psid_capabilities, &[]) }
}

unsafe fn create_token_with_caps_from(
    base_token: HANDLE,
    psid_capabilities: &[*mut c_void],
    extra_restricting_sids: &[*mut c_void],
) -> Result<HANDLE> {
    if psid_capabilities.is_empty() {
        return Err(anyhow!("no capability SIDs provided"));
    }
    let mut logon_sid_bytes = unsafe { get_logon_sid_bytes(base_token) }?;
    let psid_logon = logon_sid_bytes.as_mut_ptr() as *mut c_void;
    let mut everyone = unsafe { world_sid() }?;
    let psid_everyone = everyone.as_mut_ptr() as *mut c_void;

    // 顺序必须严格：Capabilities...、ExtraRestricting...、Logon、Everyone。
    let mut entries: Vec<SID_AND_ATTRIBUTES> =
        vec![std::mem::zeroed(); psid_capabilities.len() + extra_restricting_sids.len() + 2];
    for (i, psid) in psid_capabilities.iter().enumerate() {
        entries[i].Sid = *psid;
        entries[i].Attributes = 0;
    }
    let extras_idx = psid_capabilities.len();
    for (i, psid) in extra_restricting_sids.iter().enumerate() {
        entries[extras_idx + i].Sid = *psid;
        entries[extras_idx + i].Attributes = 0;
    }
    let logon_idx = extras_idx + extra_restricting_sids.len();
    entries[logon_idx].Sid = psid_logon;
    entries[logon_idx].Attributes = 0;
    entries[logon_idx + 1].Sid = psid_everyone;
    entries[logon_idx + 1].Attributes = 0;

    let mut new_token: HANDLE = std::ptr::null_mut();
    let flags = DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED;
    let ok = unsafe {
        CreateRestrictedToken(
            base_token,
            flags,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            entries.len() as u32,
            entries.as_mut_ptr(),
            &mut new_token,
        )
    };
    if ok == 0 {
        return Err(anyhow!("CreateRestrictedToken failed: {}", unsafe { GetLastError() }));
    }

    // 附加 restricting SID 是身份标记，不是 capability，刻意排除在 default DACL 之外，
    // 避免持有 route identity 就能获得对象访问权。
    let mut dacl_sids: Vec<*mut c_void> = Vec::with_capacity(psid_capabilities.len() + 2);
    dacl_sids.push(psid_logon);
    dacl_sids.push(psid_everyone);
    dacl_sids.extend_from_slice(psid_capabilities);
    unsafe { set_default_dacl(new_token, &dacl_sids) }?;

    unsafe { enable_single_privilege(new_token, "SeChangeNotifyPrivilege") }?;
    Ok(new_token)
}

#[cfg(test)]
#[path = "token_tests.rs"]
mod tests;
