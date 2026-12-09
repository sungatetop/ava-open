//! Windows 工具函数：宽字符转换 / SID 解析 / 命令行引用。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

/// 把 UTF-8 字符串转成 NUL 结尾的 UTF-16 缓冲区。
pub fn to_wide<S: AsRef<OsStr>>(s: S) -> Vec<u16> {
    let mut v: Vec<u16> = s.as_ref().encode_wide().collect();
    v.push(0);
    v
}

/// 把字符串 SID 解析成 SID 指针，失败返回 `None`。
///
/// # Safety
/// `sid` 必须是 NUL 结尾的 UTF-16 字符串。
pub unsafe fn convert_string_sid_to_sid(s: &str) -> Option<*mut std::ffi::c_void> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSidToSidW(StringSid: *const u16, Sid: *mut *mut std::ffi::c_void) -> i32;
    }
    let mut psid: *mut std::ffi::c_void = std::ptr::null_mut();
    let ok = unsafe { ConvertStringSidToSidW(to_wide(s).as_ptr(), &mut psid) };
    if ok != 0 {
        Some(psid)
    } else {
        None
    }
}

/// 拥有 `ConvertStringSidToSidW` 返回的 SID，drop 时 `LocalFree`。
pub struct LocalSid {
    psid: *mut std::ffi::c_void,
}

impl LocalSid {
    /// 从 SID 字符串构造（如 `S-1-5-32-544`）。
    pub fn from_string(sid: &str) -> anyhow::Result<Self> {
        let psid = unsafe { convert_string_sid_to_sid(sid) }
            .ok_or_else(|| anyhow::anyhow!("invalid SID string: {sid}"))?;
        Ok(Self { psid })
    }

    /// 裸 SID 指针（供 Windows API 调用）。
    pub fn as_ptr(&self) -> *mut std::ffi::c_void {
        self.psid
    }
}

impl Drop for LocalSid {
    fn drop(&mut self) {
        if !self.psid.is_null() {
            unsafe {
                local_free(self.psid);
            }
        }
    }
}

unsafe fn local_free(p: *mut std::ffi::c_void) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(hMem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
    unsafe { LocalFree(p) };
}

/// 按 `CommandLineToArgvW` / CRT 规则引用单个 Windows 命令行参数。
///
/// 规则：仅当反斜杠后紧跟引号时才翻倍；其余反斜杠保持原样。
pub fn quote_windows_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }

    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    let chars: Vec<char> = arg.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            let mut run = 0;
            while i + run < chars.len() && chars[i + run] == '\\' {
                run += 1;
            }
            // 反斜杠后紧跟引号：翻倍以转义引号。
            if i + run < chars.len() && chars[i + run] == '"' {
                quoted.push_str(&"\\".repeat(run * 2 + 1));
                quoted.push('"');
                i += run + 1;
            } else {
                // 尾随或中间的反斜杠保持原样（结束引号由我们追加，无需额外转义）。
                quoted.push_str(&"\\".repeat(run));
                i += run;
            }
        } else {
            quoted.push(ch);
            i += 1;
        }
    }
    quoted.push('"');
    quoted
}

/// 构造 `CreateProcessW` 风格的命令行。
pub fn argv_to_command_line(argv: &[String]) -> String {
    argv.iter().map(|arg| quote_windows_arg(arg)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[path = "winutil_tests.rs"]
mod tests;
