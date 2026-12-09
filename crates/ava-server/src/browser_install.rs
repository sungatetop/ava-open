//! 浏览器检测与扩展包安装辅助。
//!
//! 职责：
//! 1. 检测本机已安装的支持浏览器（Chrome / Edge），返回可执行文件路径；
//! 2. 将随应用分发的扩展包（`ava_chrome_extension`，解压 MV3 目录）安装到
//!    数据目录的稳定路径（`<data_dir>/browser-extension`），按版本幂等；
//! 3. 打开指定浏览器的扩展管理页（`chrome://extensions` / `edge://extensions`）。
//!
//! 说明：浏览器安全模型不允许外部程序静默加载未打包扩展，"安装"按钮的语义是
//! 一键准备（安装包 + 复制路径 + 打开扩展页），用户在扩展页开启开发者模式后
//! 「加载已解压」选择该路径即可；真正静默安装需上架商店或企业策略，属后续迭代。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

/// 随应用分发的扩展资源目录名（dev 在 src-tauri/resources 下，随包在 resource_dir 下）。
const EXTENSION_DIR_NAME: &str = "ava_chrome_extension";

/// 数据目录下扩展包安装目标子目录名。
pub const EXTENSION_INSTALL_DIR: &str = "browser-extension";

/// 检测到的浏览器。
#[derive(Debug, Clone, Serialize)]
pub struct DetectedBrowser {
    /// 浏览器标识（`chrome` / `edge`）。
    pub id: &'static str,
    /// 展示名。
    pub name: &'static str,
    /// 扩展管理页地址。
    pub extensions_url: &'static str,
    /// 是否检测到安装。
    pub detected: bool,
    /// 可执行文件路径（检测到时存在）。
    pub exe: Option<String>,
}

/// 检测本机支持浏览器（Chrome / Edge）。
pub fn detect_browsers() -> Vec<DetectedBrowser> {
    vec![
        DetectedBrowser {
            id: "chrome",
            name: "Google Chrome",
            extensions_url: "chrome://extensions/",
            exe: locate_browser(&[
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\chrome.exe",
            ])
            .or_else(|| {
                find_first_existing(&[
                    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
                ])
            })
            .or_else(|| {
                find_macos_browser(&[
                    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                ])
            })
            .or_else(|| {
                find_first_existing(&["/usr/bin/google-chrome", "/usr/bin/google-chrome-stable"])
            }),
            detected: false,
        },
        DetectedBrowser {
            id: "edge",
            name: "Microsoft Edge",
            extensions_url: "edge://extensions/",
            exe: locate_browser(&[
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe",
            ])
            .or_else(|| {
                find_first_existing(&[
                    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
                ])
            })
            .or_else(|| {
                find_macos_browser(&[
                    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                ])
            })
            .or_else(|| {
                find_first_existing(&["/usr/bin/microsoft-edge", "/usr/bin/microsoft-edge-stable"])
            }),
            detected: false,
        },
    ]
    .into_iter()
    .map(|mut b| {
        b.detected = b.exe.is_some();
        b
    })
    .collect()
}

/// Windows 注册表 App Paths 定位（依赖 `reg query`，免新增依赖）。
#[cfg(windows)]
fn locate_browser(reg_keys: &[&str]) -> Option<String> {
    for key in reg_keys {
        for hive in ["HKLM", "HKCU"] {
            let full = format!("{hive}\\{key}");
            if let Ok(out) = Command::new("reg").args(["query", &full, "/ve"]).output() {
                if !out.status.success() {
                    continue;
                }
                let text = String::from_utf8_lossy(&out.stdout);
                // 形如 "    <默认>    REG_SZ    C:\...\chrome.exe"
                for line in text.lines() {
                    if let Some(idx) = line.find("REG_SZ") {
                        let exe = line[idx + "REG_SZ".len()..].trim();
                        if !exe.is_empty() && Path::new(exe).is_file() {
                            return Some(exe.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn locate_browser(_reg_keys: &[&str]) -> Option<String> {
    None
}

/// 依次检查候选路径是否为文件（盘符路径仅 Windows 有意义）。
fn find_first_existing(candidates: &[&str]) -> Option<String> {
    candidates
        .iter()
        .map(ToString::to_string)
        .find(|c| Path::new(c).is_file())
}

/// macOS 应用路径定位。
#[cfg(target_os = "macos")]
fn find_macos_browser(candidates: &[&str]) -> Option<String> {
    candidates
        .iter()
        .map(ToString::to_string)
        .find(|c| Path::new(c).is_file())
}

#[cfg(not(target_os = "macos"))]
fn find_macos_browser(_candidates: &[&str]) -> Option<String> {
    None
}

/// 解析随应用分发的扩展资源目录（含 `manifest.json` 校验）。
///
/// 优先级：
/// 1. dev 边车布局：`ava-server.exe` 位于 `<src-tauri>/resources`，扩展同目录；
/// 2. 打包布局：`ava-server.exe` 位于 resource_dir 根，扩展在 `resources/` 子目录
///    （见 tauri.conf.json bundle.resources 映射）；
/// 3. debug 态经 `CARGO_MANIFEST_DIR` 回溯仓库内资源目录（`cargo run` 直启场景）；
/// 4. 兜底相对路径（调用方报错可见）。
pub fn resolve_extension_source() -> PathBuf {
    let name = PathBuf::from(EXTENSION_DIR_NAME);
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(4);
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(&name));
            candidates.push(dir.join("resources").join(&name));
        }
    }
    #[cfg(debug_assertions)]
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../ava-app/src-tauri/resources")
            .join(&name),
    );
    candidates.push(name);
    candidates
        .into_iter()
        .find(|c| c.join("manifest.json").is_file())
        .unwrap_or_else(|| PathBuf::from(EXTENSION_DIR_NAME))
}

/// 安装结果。
#[derive(Debug, Serialize)]
pub struct InstallResult {
    /// 安装目标路径（供「加载已解压」选择）。
    pub path: String,
    /// 扩展版本。
    pub version: String,
    /// 本次是否实际复制（false 表示同版本已安装，幂等跳过）。
    pub updated: bool,
}

/// 把扩展包安装到 `<data_dir>/browser-extension`（按版本幂等）。
///
/// 目标不存在或版本变化时整目录替换；同版本已存在则跳过（保留用户对已加载
/// 目录的稳定性——重复安装不改变路径，浏览器侧无需重新加载）。
pub fn install_extension_package(source: &Path, data_dir: &Path) -> Result<InstallResult, String> {
    let source_manifest = source.join("manifest.json");
    if !source_manifest.is_file() {
        return Err(format!("扩展资源缺失: {}", source.display()));
    }
    let version = read_manifest_version(&source_manifest)?;

    let dest_root = data_dir.join(EXTENSION_INSTALL_DIR);
    let dest = dest_root.join(EXTENSION_DIR_NAME);
    let dest_manifest = dest.join("manifest.json");

    let needs_update = match read_manifest_version(&dest_manifest) {
        Ok(v) => v != version,
        Err(_) => true,
    };
    if needs_update {
        if dest.exists() {
            std::fs::remove_dir_all(&dest).map_err(|e| format!("清理旧扩展包失败: {e}"))?;
        }
        copy_dir(source, &dest).map_err(|e| format!("复制扩展包失败: {e}"))?;
    }
    Ok(InstallResult {
        path: dest.to_string_lossy().into_owned(),
        version,
        updated: needs_update,
    })
}

/// 读取 manifest.json 的 version 字段。
fn read_manifest_version(manifest: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(manifest).map_err(|e| format!("读取 manifest 失败: {e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("解析 manifest 失败: {e}"))?;
    value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "manifest 缺少 version 字段".to_string())
}

/// 递归复制目录。
fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 用系统默认方式打开指定浏览器的扩展管理页。
///
/// 浏览器已运行时在现有实例新开标签页，未运行时启动浏览器并直达该页。
pub fn open_extensions_page(browser: &DetectedBrowser) -> Result<(), String> {
    let exe = browser
        .exe
        .as_ref()
        .ok_or_else(|| format!("未检测到 {}", browser.name))?;
    Command::new(exe)
        .arg(browser.extensions_url)
        .spawn()
        .map_err(|e| format!("启动 {0} 失败: {e}", browser.name))?;
    Ok(())
}

#[cfg(test)]
#[path = "browser_install_tests.rs"]
mod tests;
