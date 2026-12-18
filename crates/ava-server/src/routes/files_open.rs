//! 文件外部打开端点：枚举系统关联应用与按应用打开。
//!
//! 能力语义对齐 dsh `native-command` 的 `nativeFileApplications` / `openNativeFileApplication`：
//! - 枚举不修改系统默认关联；
//! - 按应用打开前按**当前**注册列表重新校验（枚举到启动之间关联可能变更）。
//!
//! - `GET /v1/files/applications?path=...`：列出该文件类型的关联应用与默认项；
//!   Windows 经注册表（`OpenWithProgids` / `OpenWithList` / `UserChoice`）+ Shell 关联查询实现：
//!   经典应用解析 exe 并提取内嵌图标；packaged 应用（AppX ProgID，如 Win11 媒体播放器）
//!   的 `shell\open\command` 仅有 DelegateExecute 代理，改从 `<ProgID>\Application`
//!   取显示名/图标（`@{...?ms-resource:...}` 间接字符串经 SHLoadIndirectString 解析）。
//!   macOS 经 NSWorkspace（osascript JXA）枚举 LaunchServices 关联（含图标/默认项/
//!   多拷贝去重）；Linux v1 返回空列表（前端退化为系统默认打开单按钮）。
//! - `POST /v1/files/open-with { path, application_id? }`：打开文件；`application_id` 省略时
//!   走系统默认（等价双击；macOS `open`、Linux `xdg-open`），提供时须为枚举结果内的应用 id
//!   （Windows exe 路径直接启动 / packaged ProgID 经 SEE_MASK_CLASSNAME 类关联激活；
//!   macOS .app 路径经 `open -a`）。
//! - `POST /v1/files/reveal { path }`：在系统文件管理器中定位文件（三平台均可用）。

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::files::resolve_target;
use crate::SharedState;
use ava_server::middleware::Identity;

/// 单个关联应用：`id` 为应用标识（Windows exe 路径 / packaged ProgID；macOS .app 路径，
/// open-with 的回传标识），`name` 为展示名，`icon` 为应用图标编码的 PNG data URL
/// （提取失败为 None，前端回退通用图标）。
#[derive(Debug, PartialEq)]
pub(crate) struct FileApplication {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
}

/// 按扩展名规范化：小写、确保以点开头。
/// （仅 Windows 注册表探测路径使用；macOS 走 LaunchServices，函数保留供跨平台单测）
#[cfg_attr(not(windows), allow(dead_code))]
fn normalize_ext(ext: &str) -> String {
    let ext = ext.trim().to_ascii_lowercase();
    if ext.starts_with('.') {
        ext
    } else {
        format!(".{ext}")
    }
}

/// 从 `shell\open\command` 模板提取可执行文件路径。
///
/// 带引号取首个引号段（不查盘）：**不要求含 `%1`** —— Win11 packaged 应用（AppX ProgID，
/// 如记事本/媒体播放器）的模板无文件参数占位，激活机制由系统接管，引号路径即其宿主 exe。
/// 无引号须含 `%1`/`%l` 占位（`%l` 为 `%1` 的长文件名别名，如 WMP 模板），防止把
/// `program -flag` 之类的命令误当路径；优先取首个空格前 token，未命中文件系统时
/// 尝试到第二个空格（覆盖 `C:\Program Files\...` 无引号路径），以存在性校验收敛切分点。
/// （仅 Windows 注册表探测路径使用；macOS 走 LaunchServices，函数保留供跨平台单测）
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_command_exe(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    if let Some(rest) = command.strip_prefix('"') {
        let end = rest.find('"')?;
        let exe = &rest[..end];
        return (!exe.is_empty()).then(|| exe.to_string());
    }
    let lower = command.to_ascii_lowercase();
    if !(lower.contains("%1") || lower.contains("%l")) {
        return None;
    }
    let first = command.split_whitespace().next()?;
    if std::path::Path::new(first).exists() {
        return Some(first.to_string());
    }
    let (_, rest) = command.split_once(' ')?;
    let second = match rest.split_once(' ') {
        Some((head, _)) => format!("{first} {head}"),
        None => format!("{first} {rest}"),
    };
    std::path::Path::new(&second).exists().then_some(second)
}

#[cfg(windows)]
mod win_impl {
    use super::{normalize_ext, parse_command_exe, FileApplication};
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine as _;
    use std::collections::BTreeMap;

    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT,
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };
    // ShellExecuteW 在 Shell 模块内，但签名引用 WindowsAndMessaging 的 SHOW_WINDOW_CMD，
    // 需同时开启 Win32_UI_WindowsAndMessaging feature。
    use windows_sys::Win32::UI::Shell::{
        AssocQueryStringW, SHDefExtractIconW, SHLoadIndirectString, ShellExecuteExW, ShellExecuteW,
        ASSOCF_NONE, ASSOCSTR_FRIENDLYAPPNAME, SEE_MASK_CLASSNAME, SEE_MASK_FLAG_NO_UI,
        SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

    /// UTF-8 → 以 null 结尾的 UTF-16。
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 宽字符缓冲 → String（截到首个 null）。
    fn from_wide(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    /// 展开 `%VAR%` 环境变量（REG_EXPAND_SZ 值需要）。
    fn expand_env(s: &str) -> String {
        let src = wide(s);
        let mut dst = [0u16; 1024];
        // SAFETY: src 以 null 结尾，dst 容量 1024 由返回值约束。
        let n =
            unsafe { ExpandEnvironmentStringsW(src.as_ptr(), dst.as_mut_ptr(), dst.len() as u32) };
        if n == 0 || n as usize > dst.len() {
            return s.to_string();
        }
        from_wide(&dst[..n as usize])
    }

    /// 打开注册表子键（只读）。
    fn open_key(root: HKEY, subkey: &str) -> Option<HKEY> {
        let subkey_w = wide(subkey);
        let mut hk: HKEY = std::ptr::null_mut();
        // SAFETY: subkey_w 以 null 结尾，phkresult 指向本地变量。
        (unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hk) } == 0).then_some(hk)
    }

    /// 读注册表字符串值（REG_SZ / REG_EXPAND_SZ，后者自动展开环境变量）；`value=None` 读默认值。
    pub(super) fn reg_read_string(root: HKEY, subkey: &str, value: Option<&str>) -> Option<String> {
        let hk = open_key(root, subkey)?;
        let result = unsafe {
            let value_w = wide(value.unwrap_or(""));
            let mut ty: u32 = 0;
            let mut size: u32 = 0;
            let probed = RegQueryValueExW(
                hk,
                value_w.as_ptr(),
                std::ptr::null(),
                &mut ty,
                std::ptr::null_mut(),
                &mut size,
            ) == 0
                && matches!(ty, REG_SZ | REG_EXPAND_SZ)
                && size >= 2;
            if !probed {
                RegCloseKey(hk);
                return None;
            }
            let mut data = vec![0u8; size as usize];
            let read = RegQueryValueExW(
                hk,
                value_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                data.as_mut_ptr(),
                &mut size,
            ) == 0;
            RegCloseKey(hk);
            if !read {
                return None;
            }
            let u16s = std::slice::from_raw_parts(data.as_ptr() as *const u16, data.len() / 2);
            let raw = from_wide(u16s);
            Some(if ty == REG_EXPAND_SZ {
                expand_env(&raw)
            } else {
                raw
            })
        };
        result.filter(|s| !s.trim().is_empty())
    }

    /// 枚举子键下的全部值名（用于 `OpenWithProgids` 等「值名即内容」的键）。
    fn reg_enum_value_names(root: HKEY, subkey: &str) -> Vec<String> {
        let Some(hk) = open_key(root, subkey) else {
            return Vec::new();
        };
        let mut names = Vec::new();
        let mut index: u32 = 0;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let mut ty: u32 = 0;
            let mut size: u32 = 0;
            // SAFETY: 缓冲与长度指针成对传入，仅读取值名。
            let st = unsafe {
                RegEnumValueW(
                    hk,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null(),
                    &mut ty,
                    std::ptr::null_mut(),
                    &mut size,
                )
            };
            if st != 0 {
                break;
            }
            index += 1;
            names.push(String::from_utf16_lossy(&name_buf[..name_len as usize]));
        }
        // SAFETY: hk 由 open_key 成功打开。
        unsafe { RegCloseKey(hk) };
        names
    }

    /// Shell 关联查询：友好应用名（失败返回 None，调用方回退原始标识）。
    fn assoc_friendly_name(assoc: &str) -> Option<String> {
        let assoc_w = wide(assoc);
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: assoc_w 以 null 结尾，buf/len 成对传入。
        let hr = unsafe {
            AssocQueryStringW(
                ASSOCF_NONE,
                ASSOCSTR_FRIENDLYAPPNAME,
                assoc_w.as_ptr(),
                std::ptr::null(),
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        (hr == 0).then(|| from_wide(&buf[..len as usize]))
    }

    /// ProgID → 可执行文件路径（`shell\open\command` 解析 + 存在性校验）。
    fn progid_exe(progid: &str) -> Option<String> {
        let cmd = reg_read_string(
            HKEY_CLASSES_ROOT,
            &format!(r"{progid}\shell\open\command"),
            None,
        )?;
        let exe = parse_command_exe(&cmd)?;
        std::path::Path::new(&exe).exists().then_some(exe)
    }

    /// 应用可执行名（如 `notepad.exe`）→ 完整路径：依次尝试
    /// `HKCR\Applications\<exe>` → `HKCR\<stem>_auto_file` → `App Paths\<exe>`。
    fn application_exe(exe_name: &str) -> Option<String> {
        if let Some(cmd) = reg_read_string(
            HKEY_CLASSES_ROOT,
            &format!(r"Applications\{exe_name}\shell\open\command"),
            None,
        ) {
            if let Some(exe) = parse_command_exe(&cmd) {
                if std::path::Path::new(&exe).exists() {
                    return Some(exe);
                }
            }
        }
        let stem = exe_name.strip_suffix(".exe").unwrap_or(exe_name);
        if let Some(cmd) = reg_read_string(
            HKEY_CLASSES_ROOT,
            &format!(r"{stem}_auto_file\shell\open\command"),
            None,
        ) {
            if let Some(exe) = parse_command_exe(&cmd) {
                if std::path::Path::new(&exe).exists() {
                    return Some(exe);
                }
            }
        }
        let sub = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe_name}");
        let app_path = reg_read_string(HKEY_LOCAL_MACHINE, &sub, None)
            .or_else(|| reg_read_string(HKEY_CURRENT_USER, &sub, None))?;
        std::path::Path::new(&app_path).exists().then_some(app_path)
    }

    /// 解析 Shell 间接字符串（`@{包全名?ms-resource:...}` / `@file,-id` → 真实值），
    /// 如 packaged 应用显示名「媒体播放器」与图标资源路径。非间接串或不支持时返回 None。
    pub(super) fn load_indirect_string(source: &str) -> Option<String> {
        if !source.starts_with('@') {
            return None;
        }
        let src_w = wide(source);
        let mut buf = [0u16; 1024];
        // SAFETY: src_w 以 null 结尾，buf/容量成对传入，reserved 未使用传 null。
        let hr = unsafe {
            SHLoadIndirectString(
                src_w.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                std::ptr::null(),
            )
        };
        (hr == 0).then(|| from_wide(&buf))
    }

    /// 打包应用图标资源（PNG 文件）→ 32px PNG data URL。资源不可读/解码失败为 None
    /// （图标缺失不影响应用可用性，前端回退通用图标）。
    fn png_file_icon_data_url(path: &str) -> Option<String> {
        let bytes = std::fs::read(path).ok()?;
        let img = image::load_from_memory(&bytes).ok()?;
        let thumb = img.resize(32, 32, image::imageops::FilterType::Lanczos3);
        let mut png = std::io::Cursor::new(Vec::new());
        thumb.write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(format!(
            "data:image/png;base64,{}",
            BASE64.encode(png.into_inner())
        ))
    }

    /// AppX 打包应用（Win11 现代默认关联，如媒体播放器）解析：ProgID 的
    /// `shell\open\command` 仅有 DelegateExecute 代理、无 exe 模板，改从
    /// `<ProgID>\Application` 取显示名/图标。id 直接用 ProgID（打开走类关联激活）。
    /// 无 `Application` 子键（经典 ProgID）返回 None。
    pub(super) fn packaged_application(progid: &str) -> Option<FileApplication> {
        let app_key = format!(r"{progid}\Application");
        let raw_name = reg_read_string(HKEY_CLASSES_ROOT, &app_key, Some("ApplicationName"))?;
        let name = if raw_name.starts_with('@') {
            load_indirect_string(&raw_name).unwrap_or_else(|| progid.to_string())
        } else {
            raw_name
        };
        let icon = reg_read_string(HKEY_CLASSES_ROOT, &app_key, Some("ApplicationIcon"))
            .and_then(|s| load_indirect_string(&s))
            .and_then(|p| png_file_icon_data_url(&p));
        Some(FileApplication {
            id: progid.to_string(),
            name,
            icon,
        })
    }

    /// 图标提取边长（菜单项 14px 显示，2x HiDPI 需 28px，取 32 留余量）。
    const ICON_SIZE: i32 = 32;

    /// 提取 exe 内嵌图标为 PNG（base64），失败返回 None。
    /// SHDefExtractIconW 取 HICON → GetDIBits 取 32bpp 预乘 BGRA → 还原非预乘 RGBA → PNG。
    pub fn extract_icon_png(exe: &str) -> Option<String> {
        unsafe {
            let path_w = wide(exe);
            let mut hicon: HICON = std::ptr::null_mut();
            // nIconSize 低字为 large 尺寸、高字为 small 尺寸；只取 large。
            let size_arg = (ICON_SIZE as u32) | ((ICON_SIZE as u32) << 16);
            let hr = SHDefExtractIconW(
                path_w.as_ptr(),
                0,
                0,
                &mut hicon,
                std::ptr::null_mut(),
                size_arg,
            );
            if hr < 0 || hicon.is_null() {
                return None;
            }
            let result = hicon_to_png_base64(hicon);
            DestroyIcon(hicon);
            result
        }
    }

    /// HICON → 色位图 → 非预乘 RGBA → PNG base64。
    unsafe fn hicon_to_png_base64(hicon: HICON) -> Option<String> {
        let mut info: ICONINFO = std::mem::zeroed();
        if GetIconInfo(hicon, &mut info) == 0 {
            return None;
        }
        // GetIconInfo 成功时返回的两个位图由调用方释放。
        let color = info.hbmColor;
        let mask = info.hbmMask;
        let result = (|| {
            if color.is_null() {
                return None;
            }
            // 色位图实际尺寸可能与请求值不同，按实际宽高取像素。
            let mut bm: BITMAP = std::mem::zeroed();
            if GetObjectW(
                color,
                std::mem::size_of::<BITMAP>() as i32,
                (&mut bm as *mut BITMAP).cast(),
            ) == 0
                || bm.bmWidth <= 0
                || bm.bmHeight <= 0
            {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            let hdc = CreateCompatibleDC(std::ptr::null_mut());
            if hdc.is_null() {
                return None;
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h; // top-down
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                hdc,
                color,
                0,
                h as u32,
                pixels.as_mut_ptr().cast(),
                &mut bi,
                DIB_RGB_COLORS,
            );
            DeleteDC(hdc);
            if lines != h {
                return None;
            }
            // 32bpp HICON 色位图为预乘 alpha BGRA，还原为非预乘 RGBA（PNG 语义）。
            for px in pixels.as_chunks_mut::<4>().0 {
                let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
                if a == 0 {
                    px.fill(0);
                } else {
                    px[0] = ((r as u16 * 255) / a as u16) as u8;
                    px[1] = ((g as u16 * 255) / a as u16) as u8;
                    px[2] = ((b as u16 * 255) / a as u16) as u8;
                    px[3] = a;
                }
            }
            let img = image::RgbaImage::from_raw(w as u32, h as u32, pixels)?;
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png).ok()?;
            // 带 data URL 前缀：前端 <img src> 直接可用（纯 base64 会被当作相对路径 404）。
            Some(format!(
                "data:image/png;base64,{}",
                BASE64.encode(png.into_inner())
            ))
        })();
        if !mask.is_null() {
            DeleteObject(mask);
        }
        if !color.is_null() {
            DeleteObject(color);
        }
        result
    }

    /// 把一个 ProgID 关联并入应用集合（key = id 小写，去重同应用多注册项），
    /// 返回并入后的应用 id（经典应用 = exe 路径；packaged 应用 = ProgID），供默认项标记。
    fn add_progid(apps: &mut BTreeMap<String, FileApplication>, progid: &str) -> Option<String> {
        if let Some(exe) = progid_exe(progid) {
            let name = assoc_friendly_name(progid).unwrap_or_else(|| progid.to_string());
            apps.entry(exe.to_lowercase()).or_insert(FileApplication {
                id: exe.clone(),
                name,
                icon: extract_icon_png(&exe),
            });
            return Some(exe);
        }
        // 经典 exe 解析失败 → 尝试 AppX 打包应用（如 Win11 媒体播放器）。
        let app = packaged_application(progid)?;
        let id = app.id.clone();
        apps.entry(id.to_lowercase()).or_insert(app);
        Some(id)
    }

    /// 把 FileExts `OpenWithList` 记录的一个应用可执行名并入集合。
    fn add_application_exe(apps: &mut BTreeMap<String, FileApplication>, exe_name: &str) {
        let Some(exe) = application_exe(exe_name) else {
            return;
        };
        let stem = exe_name.strip_suffix(".exe").unwrap_or(exe_name);
        let name = assoc_friendly_name(exe_name)
            .or_else(|| assoc_friendly_name(&format!("{stem}_auto_file")))
            .unwrap_or_else(|| stem.to_string());
        apps.entry(exe.to_lowercase()).or_insert(FileApplication {
            id: exe.clone(),
            name,
            icon: extract_icon_png(&exe),
        });
    }

    /// 枚举文件扩展名（取自路径）的关联应用；default 为 UserChoice ProgID 解析出的应用 id（在列表中才标记）。
    pub fn enumerate(file: &std::path::Path) -> (Vec<FileApplication>, Option<String>) {
        let ext = file
            .extension()
            .map(std::ffi::OsStr::to_string_lossy)
            .unwrap_or_default();
        let ext = normalize_ext(&ext);
        let mut apps: BTreeMap<String, FileApplication> = BTreeMap::new();

        // 1. HKCR\<ext>\OpenWithProgids：值名即候选 ProgID 列表。
        for progid in reg_enum_value_names(HKEY_CLASSES_ROOT, &format!(r"{ext}\OpenWithProgids")) {
            let _ = add_progid(&mut apps, &progid);
        }
        // 2. HKCR\<ext> 默认值：该扩展的类 ProgID。
        if let Some(progid) = reg_read_string(HKEY_CLASSES_ROOT, &ext, None) {
            let _ = add_progid(&mut apps, &progid);
        }
        // 3. FileExts\<ext>\OpenWithList：用户历史「打开方式」MRU（MRUList 给出顺序）。
        let file_exts = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\OpenWithList"
        );
        let mru =
            reg_read_string(HKEY_CURRENT_USER, &file_exts, Some("MRUList")).unwrap_or_default();
        for ch in mru.chars() {
            if let Some(exe_name) =
                reg_read_string(HKEY_CURRENT_USER, &file_exts, Some(&ch.to_string()))
            {
                add_application_exe(&mut apps, &exe_name);
            }
        }

        // 4. UserChoice ProgID（系统当前默认关联）必须进列表：它可能未注册进
        //    OpenWithProgids（如 Word.Document.12），缺了会让默认程序无从选择。
        let user_choice = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice"
        );
        let choice_progid = reg_read_string(HKEY_CURRENT_USER, &user_choice, Some("ProgId"));
        // 默认项 id：UserChoice ProgID 并入后的应用 id（经典 = exe 路径；
        // packaged = ProgID 本身）。两类解析都失败时维持无默认标记。
        let default = choice_progid
            .as_deref()
            .and_then(|pid| add_progid(&mut apps, pid));

        // 纯可选列表语义：按名称排序，不做默认置顶（default 仅用于角标标注）。
        let mut list: Vec<FileApplication> = apps.into_values().collect();
        list.sort_by_key(|a| a.name.to_lowercase());
        (list, default)
    }

    /// 以 ProgID 类关联激活打开文件（packaged 应用：`shell\open\command` 仅
    /// DelegateExecute 代理，须交由 Shell 的类激活路径处理，与「双击」激活一致）。
    /// FLAG_NO_UI：失败不弹系统错误框，错误经返回值交给调用方 toast。
    ///
    /// # SAFETY
    /// progid_w / file_w 缓冲须以 null 结尾并在调用期间存活（本地变量覆盖该约束）。
    unsafe fn shell_execute_class(progid_w: &[u16], file_w: &[u16]) -> Result<(), String> {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_CLASSNAME | SEE_MASK_FLAG_NO_UI;
        info.lpClass = progid_w.as_ptr();
        info.lpFile = file_w.as_ptr();
        info.nShow = 1; // SW_SHOWNORMAL
        if ShellExecuteExW(&mut info) != 0 {
            Ok(())
        } else {
            Err(format!(
                "系统激活应用失败（{}）",
                std::io::Error::last_os_error()
            ))
        }
    }

    /// 打开文件：无 `application_id` 走系统默认（等价双击）；提供时先按当前枚举结果
    /// 重新校验（对齐 dsh 的重新验证语义），exe 路径 id 直接以文件为参数启动，
    /// packaged ProgID id 经类关联激活。
    pub fn open_with(file: &std::path::Path, application_id: Option<&str>) -> Result<(), String> {
        let file_w = wide(&file.to_string_lossy());
        let ret = unsafe {
            match application_id.filter(|s| !s.trim().is_empty()) {
                None => ShellExecuteW(
                    std::ptr::null_mut() as HWND,
                    wide("open").as_ptr(),
                    file_w.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1, // SW_SHOWNORMAL
                ),
                Some(id) => {
                    let (apps, _) = enumerate(file);
                    if !apps.iter().any(|a| a.id == id) {
                        return Err("该应用已不在当前文件类型的关联列表中".to_string());
                    }
                    // id 两类：绝对 exe 路径（经典应用）直接启动；
                    // packaged ProgID 走 SEE_MASK_CLASSNAME 类关联激活。
                    let exe_path = std::path::Path::new(id);
                    if exe_path.is_absolute() && exe_path.exists() {
                        let exe_w = wide(id);
                        ShellExecuteW(
                            std::ptr::null_mut() as HWND,
                            std::ptr::null(),
                            exe_w.as_ptr(),
                            file_w.as_ptr(),
                            std::ptr::null(),
                            1, // SW_SHOWNORMAL
                        )
                    } else {
                        let progid_w = wide(id);
                        return shell_execute_class(&progid_w, &file_w);
                    }
                }
            }
        };
        // ShellExecuteW 约定：返回值 > 32 表示成功。
        if ret as usize > 32 {
            Ok(())
        } else {
            Err(format!(
                "系统启动应用失败（ShellExecuteW code {}）",
                ret as usize
            ))
        }
    }
}

#[cfg(windows)]
pub use win_impl::{enumerate, open_with};

/// macOS 实现：经 LaunchServices（NSWorkspace）枚举关联应用，`open` / `open -a` 打开。
/// 枚举脚本为内嵌 osascript JXA（对齐 dsh `file-applications.ts` 的 MAC_APPLICATIONS）：
/// 文件路径经 argv 传入，绝不拼进脚本源码；无 mac 专属 Rust API，仅调用系统自带的
/// `/usr/bin/osascript`。
#[cfg(target_os = "macos")]
mod mac_impl {
    use super::FileApplication;
    use serde::Deserialize;
    use std::collections::HashMap;
    use std::process::Command;

    /// AppKit JXA 脚本：返回 JSON 数组——可打开该文件的应用（LaunchServices 偏好序），
    /// 每项含 .app 路径（id）、显示名、32px PNG 图标（data URL）、是否系统默认、
    /// bundle id 与版本（供多拷贝去重）。
    const MAC_APPLICATIONS: &str = r#"
ObjC.import('AppKit');
function run(argv) {
  var workspace = $.NSWorkspace.sharedWorkspace;
  var file = $.NSURL.fileURLWithPath(argv[0]);
  var preferred = workspace.URLForApplicationToOpenURL(file);
  var preferredPath = preferred.isNil() ? null : ObjC.unwrap(preferred.path);
  var urls = workspace.URLsForApplicationsToOpenURL(file);
  var apps = [];
  for (var i = 0; i < urls.count; i++) {
    var url = urls.objectAtIndex(i);
    var path = ObjC.unwrap(url.path);
    var image = null;
    var icon = workspace.iconForFile(path);
    var thumbnail = $.NSImage.alloc.initWithSize($.NSMakeSize(32, 32));
    thumbnail.lockFocus;
    icon.drawInRectFromRectOperationFraction($.NSMakeRect(0, 0, 32, 32), $.NSZeroRect, $.NSCompositingOperationSourceOver, 1);
    thumbnail.unlockFocus;
    var bitmap = $.NSBitmapImageRep.imageRepWithData(thumbnail.TIFFRepresentation);
    var png = bitmap.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({}));
    image = png.isNil() ? null : 'data:image/png;base64,' + ObjC.unwrap(png.base64EncodedStringWithOptions(0));
    var bundle = $.NSBundle.bundleWithURL(url);
    var bundleId = bundle.isNil() || bundle.bundleIdentifier.isNil() ? null : ObjC.unwrap(bundle.bundleIdentifier);
    var version = bundle.isNil() ? null : bundle.objectForInfoDictionaryKey('CFBundleShortVersionString');
    apps.push({
      id: path,
      name: ObjC.unwrap($.NSFileManager.defaultManager.displayNameAtPath(path)),
      icon: image,
      default: path === preferredPath,
      bundle: bundleId,
      version: version === null || version.isNil() ? null : String(ObjC.unwrap(version))
    });
  }
  return JSON.stringify(apps);
}"#;

    /// JXA 输出单项。字段缺失（JSON 序列化丢弃 undefined）一律按 null 处理。
    #[derive(Deserialize)]
    struct MacApp {
        id: String,
        name: String,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        default: bool,
        #[serde(default)]
        bundle: Option<String>,
        #[serde(default)]
        version: Option<String>,
    }

    /// 枚举可打开该文件的应用与默认项（LaunchServices 偏好序，不重排）。
    /// osascript 不可用 / 输出异常时返回空列表（前端退化为默认打开单按钮）。
    pub fn enumerate(file: &std::path::Path) -> (Vec<FileApplication>, Option<String>) {
        let Ok(output) = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", MAC_APPLICATIONS])
            .arg(file)
            .output()
        else {
            return (Vec::new(), None);
        };
        if !output.status.success() {
            return (Vec::new(), None);
        }
        let Ok(apps) =
            serde_json::from_str::<Vec<MacApp>>(&String::from_utf8_lossy(&output.stdout))
        else {
            return (Vec::new(), None);
        };
        let default = apps.iter().find(|a| a.default).map(|a| a.id.clone());
        (dedupe(apps), default)
    }

    /// 展示去重：自更新应用会在磁盘上留多份拷贝，LaunchServices 逐份注册导致列表重复；
    /// bundle id + 显示名相同的拷贝折叠为一条（默认标记者优先，否则版本最高），位置取
    /// 组内首个，对齐 Finder 的「一个应用一个条目」行为。
    fn dedupe(apps: Vec<MacApp>) -> Vec<FileApplication> {
        let mut order: Vec<MacApp> = Vec::new();
        let mut groups: HashMap<String, usize> = HashMap::new();
        for app in apps {
            let Some(bundle) = &app.bundle else {
                order.push(app);
                continue;
            };
            let key = format!("{bundle}\u{0}{}", app.name);
            match groups.get(&key) {
                None => {
                    groups.insert(key, order.len());
                    order.push(app);
                }
                Some(&index) => {
                    let held = &order[index];
                    if held.default
                        || (compare_versions(app.version.as_deref(), held.version.as_deref()) <= 0
                            && !app.default)
                    {
                        continue;
                    }
                    order[index] = app;
                }
            }
        }
        order
            .into_iter()
            .map(|a| FileApplication {
                id: a.id,
                name: a.name,
                icon: a.icon,
            })
            .collect()
    }

    /// 点分版本号数值比较；缺失段计 0，缺版本排最低（对齐 dsh compareVersions）。
    fn compare_versions(left: Option<&str>, right: Option<&str>) -> i64 {
        match (left, right) {
            (None, None) => 0,
            (None, Some(_)) => -1,
            (Some(_), None) => 1,
            (Some(l), Some(r)) => {
                let ls: Vec<i64> = l.split('.').map(|s| s.parse().unwrap_or(0)).collect();
                let rs: Vec<i64> = r.split('.').map(|s| s.parse().unwrap_or(0)).collect();
                for i in 0..ls.len().max(rs.len()) {
                    let a = ls.get(i).copied().unwrap_or(0);
                    let b = rs.get(i).copied().unwrap_or(0);
                    if a != b {
                        return a - b;
                    }
                }
                0
            }
        }
    }

    /// 打开文件：无 `application_id` 走系统默认（`open <file>`，等价双击）；提供时先按
    /// 当前枚举重新校验（id 为 .app 路径），再 `open -a <id> <file>`。
    pub fn open_with(file: &std::path::Path, application_id: Option<&str>) -> Result<(), String> {
        match application_id.filter(|s| !s.trim().is_empty()) {
            None => launch(Command::new("open").arg(file)),
            Some(id) => {
                let (apps, _) = enumerate(file);
                if !apps.iter().any(|a| a.id == id) {
                    return Err("该应用已不在当前文件类型的关联列表中".to_string());
                }
                launch(Command::new("open").arg("-a").arg(id).arg(file))
            }
        }
    }

    /// 以子进程状态判定打开成败（`open` 非零退出即失败）。
    fn launch(cmd: &mut Command) -> Result<(), String> {
        let status = cmd.status().map_err(|e| format!("系统打开文件失败: {e}"))?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| format!("系统打开文件失败（exit {}）", status.code().unwrap_or(-1)))
    }
}

#[cfg(target_os = "macos")]
pub use mac_impl::{enumerate, open_with};

/// 在系统文件管理器中定位文件（Windows: `explorer /select`；macOS: `open -R`；Linux: `xdg-open` 所在目录）。
/// 文件资源管理器为前端「打开」菜单的常驻项，三平台均须可用。
pub fn reveal_in_manager(file: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        // explorer 对 /select 的退出码不可靠（常返回 1），以进程启动成功为准。
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", file.display()))
            .spawn()
            .map_err(|e| format!("启动文件资源管理器失败: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(file)
            .spawn()
            .map_err(|e| format!("启动 Finder 失败: {e}"))?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let dir = file.parent().unwrap_or(file);
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("启动文件管理器失败: {e}"))?;
        Ok(())
    }
}

/// Linux 等其余平台降级：无可靠的关联应用枚举 API，返回空列表（前端退化为单按钮）；
/// 默认打开走 `xdg-open`，按应用打开不支持。
#[cfg(not(any(windows, target_os = "macos")))]
mod fallback_impl {
    use super::FileApplication;

    pub fn enumerate(_file: &std::path::Path) -> (Vec<FileApplication>, Option<String>) {
        (Vec::new(), None)
    }

    pub fn open_with(file: &std::path::Path, application_id: Option<&str>) -> Result<(), String> {
        match application_id.filter(|s| !s.trim().is_empty()) {
            None => {
                let status = std::process::Command::new("xdg-open")
                    .arg(file)
                    .status()
                    .map_err(|e| format!("系统打开文件失败: {e}"))?;
                status.success().then_some(()).ok_or_else(|| {
                    format!("系统打开文件失败（exit {}）", status.code().unwrap_or(-1))
                })
            }
            Some(_) => Err("按指定应用打开暂不支持当前平台".to_string()),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub use fallback_impl::{enumerate, open_with};

/// GET /v1/files/applications?path=...&workspace_path=...
/// 枚举文件类型的系统关联应用与默认项。
async fn files_applications(
    State(state): State<SharedState>,
    identity: Identity,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = q
        .get("path")
        .map(std::string::String::as_str)
        .ok_or((StatusCode::BAD_REQUEST, "missing path".to_string()))?;
    let target = resolve_target(
        &state,
        identity.partition(),
        rel,
        q.get("workspace_path").map(std::string::String::as_str),
    )
    .await?;
    if !target.is_file() {
        return Err((StatusCode::BAD_REQUEST, format!("not a file: {rel}")));
    }
    let (apps, default) = enumerate(&target);
    Ok(Json(json!({
        "path": rel,
        "applications": apps
            .iter()
            .map(|a| json!({ "id": a.id, "name": a.name, "icon": a.icon }))
            .collect::<Vec<_>>(),
        "default": default,
    })))
}

/// POST /v1/files/open-with `{ path, workspace_path?, application_id? }`。
/// 打开文件；`application_id` 省略时用系统默认程序。
async fn files_open_with(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = body
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing path".to_string()))?;
    let app_id = body.get("application_id").and_then(|v| v.as_str());
    let target = resolve_target(
        &state,
        identity.partition(),
        rel,
        body.get("workspace_path").and_then(|v| v.as_str()),
    )
    .await?;
    if !target.is_file() {
        return Err((StatusCode::BAD_REQUEST, format!("not a file: {rel}")));
    }
    open_with(&target, app_id).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// POST /v1/files/reveal `{ path, workspace_path? }`。
/// 在系统文件管理器中定位文件（前端「打开」菜单常驻项，三平台均可用）。
async fn files_reveal(
    State(state): State<SharedState>,
    identity: Identity,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let rel = body
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or((StatusCode::BAD_REQUEST, "missing path".to_string()))?;
    let target = resolve_target(
        &state,
        identity.partition(),
        rel,
        body.get("workspace_path").and_then(|v| v.as_str()),
    )
    .await?;
    if !target.is_file() {
        return Err((StatusCode::BAD_REQUEST, format!("not a file: {rel}")));
    }
    reveal_in_manager(&target).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// 文件外部打开端点路由。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/v1/files/applications", get(files_applications))
        .route("/v1/files/open-with", post(files_open_with))
        .route("/v1/files/reveal", post(files_reveal))
}

#[cfg(test)]
#[path = "files_open_tests.rs"]
mod tests;
