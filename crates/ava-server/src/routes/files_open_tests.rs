//! `files_open` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{normalize_ext, parse_command_exe};

#[test]
fn normalize_ext_lowercases_and_ensures_leading_dot() {
    assert_eq!(normalize_ext("TXT"), ".txt");
    assert_eq!(normalize_ext(".Txt"), ".txt");
    assert_eq!(normalize_ext("md"), ".md");
    assert_eq!(normalize_ext(".md"), ".md");
    assert_eq!(normalize_ext("  PDF  "), ".pdf");
}

#[test]
fn quoted_command_extracts_first_quoted_segment() {
    // 引号分支纯解析，不查文件系统。
    assert_eq!(
        parse_command_exe(r#""C:\tools\app.exe" /open "%1""#).as_deref(),
        Some(r"C:\tools\app.exe")
    );
    assert_eq!(
        parse_command_exe(r#""C:\Program Files\App\bin\a.exe" "%1""#).as_deref(),
        Some(r"C:\Program Files\App\bin\a.exe")
    );
}

#[test]
fn quoted_command_without_closing_quote_is_rejected() {
    assert_eq!(parse_command_exe(r#""C:\tools\app.exe /open %1"#), None);
}

#[test]
fn empty_command_is_rejected() {
    assert_eq!(parse_command_exe(""), None);
    assert_eq!(parse_command_exe("   "), None);
}

#[test]
fn command_without_file_placeholder_is_rejected() {
    // 无引号且无 %1/%l 占位的命令无法承载目标文件，必须排除（避免把 `program -flag` 误当路径）。
    assert_eq!(parse_command_exe(r"C:\tools\app.exe"), None);
    assert_eq!(parse_command_exe(r"C:\tools\app.exe /flag"), None);
}

#[test]
fn quoted_command_without_placeholder_is_accepted_for_packaged_apps() {
    // Win11 packaged 应用（AppX ProgID，如记事本）模板无文件参数占位，
    // 引号路径即宿主 exe，须接受（启动时由调用方统一附带文件参数）。
    assert_eq!(
        parse_command_exe(
            r#""C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2607.14.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe""#
        )
        .as_deref(),
        Some(r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2607.14.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe")
    );
}

#[cfg(windows)]
#[test]
fn unquoted_placeholder_l_is_accepted() {
    // `%l` 是 `%1` 的长文件名别名（如 WMP 模板），无引号路径须兼容。
    assert_eq!(
        parse_command_exe(r#"C:\Windows\System32\notepad.exe /prefetch:9 "%L""#).as_deref(),
        Some(r"C:\Windows\System32\notepad.exe")
    );
}

#[cfg(windows)]
#[test]
fn unquoted_existing_single_token_resolves() {
    // Windows 恒存在的无空格路径：首个空格前 token 即可执行文件。
    assert_eq!(
        parse_command_exe(r"C:\Windows\System32\notepad.exe %1").as_deref(),
        Some(r"C:\Windows\System32\notepad.exe")
    );
}

#[cfg(windows)]
#[test]
fn unquoted_missing_paths_are_rejected() {
    // 不存在的无引号路径（单 token 与两段拼接均不存在）→ None。
    assert_eq!(
        parse_command_exe(r"C:\ava_no_such_dir_zz\ava_no_such_app.exe %1"),
        None
    );
}

#[test]
fn enumerate_unknown_extension_is_empty() {
    // 不存在的扩展名：Windows 注册表无对应键 → 空列表；macOS LaunchServices 无关联 → 空；
    // 其余平台 stub 恒空。
    let (apps, default) = super::enumerate(std::path::Path::new("ava_no_such_ext_zz"));
    assert_eq!(apps.len(), 0);
    assert_eq!(default, None);
}

#[cfg(windows)]
use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;

#[cfg(windows)]
#[test]
fn load_indirect_string_rejects_plain_string() {
    // 非间接串（不以 @ 开头）直接拒绝，调用方自行回退原始串。
    assert_eq!(super::win_impl::load_indirect_string("记事本"), None);
}

#[cfg(windows)]
#[test]
fn packaged_application_rejects_classic_progid() {
    // 经典 ProgID（txtfile 恒存在、永无 Application 子键）→ None；
    // 仅 AppX 打包应用（如媒体播放器）才从 <ProgID>\Application 解析。
    assert_eq!(super::win_impl::packaged_application("txtfile"), None);
}

#[cfg(windows)]
#[test]
fn enumerate_marks_packaged_userchoice_default() {
    // UserChoice 为 AppX 打包应用时（shell\open\command 仅 DelegateExecute），
    // 默认项仍须从 <ProgID>\Application 解析进列表并标记：id 即该 ProgID 本身。
    // 用本机真实存在的 .mp4 关联验证；个别无 .mp4 UserChoice 的环境跳过。
    let uc = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.mp4\UserChoice";
    let Some(choice) = super::win_impl::reg_read_string(HKEY_CURRENT_USER, uc, Some("ProgId"))
    else {
        return;
    };
    if !choice.starts_with("AppX") {
        return;
    }
    let (apps, default) = super::enumerate(std::path::Path::new("video.mp4"));
    let entry = apps.iter().find(|a| a.id == choice);
    assert!(entry.is_some(), "packaged UserChoice {choice} 须进关联列表");
    assert_eq!(default.as_deref(), Some(choice.as_str()));
    assert!(!entry.unwrap().name.is_empty());
}
