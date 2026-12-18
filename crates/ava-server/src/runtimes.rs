//! 内嵌运行时安装器。
//!
//! 把随安装包分发的 Node.js / Python 便携运行时归档（`runtimes/node.zip`、
//! `runtimes/python.zip`）在 server 启动时解压到统一数据目录
//! `<data_dir>/runtimes/{node,python}`，供系统提示词告知路径（`runtimes_info_section`）、
//! 供终端与脚本工具按绝对路径调用。
//!
//! 安装语义：
//! - 幂等：目标入口可执行文件已存在则跳过（升级需删除目标目录后重启触发重装）；
//! - 原子：先解压到 `.staging` 临时目录，再与目标目录 rename 交换，失败自动回滚；
//! - 安全：zip 条目经 `enclosed_name()` 校验防 `../` 逃逸；跳过 Windows 超长路径条目。
//!
//! 归档目录定位优先级（对齐 `browser_control::resolve_daemon_path` 边车定位模式）：
//! 1. `AVA_RUNTIMES_DIR` 环境变量显式指定（开发 / 自定义部署）；
//! 2. 当前可执行文件同目录下的 `runtimes/`（生产 Tauri 资源目录 / dev 的
//!    `src-tauri/resources`，dev.ps1 已把边车拷贝到该目录，与归档同级）；
//! 3. 当前工作目录下的 `runtimes/`。

use std::fs;
use std::path::{Path, PathBuf};

/// 运行时归档所在子目录名（与边车可执行文件同目录约定）。
const RUNTIMES_DIR_NAME: &str = "runtimes";

/// Windows 下跳过解压的路径长度上限（MAX_PATH 预留余量）。
#[cfg(windows)]
const MAX_ENTRY_PATH_LEN: usize = 240;

/// 内嵌运行时规格表。
struct EmbeddedRuntimeSpec {
    id: &'static str,
    display_name: &'static str,
    archive_name: &'static str,
    entry_windows: &'static str,
    entry_unix: &'static str,
}

const EMBEDDED_RUNTIMES: [EmbeddedRuntimeSpec; 2] = [
    EmbeddedRuntimeSpec {
        id: "node",
        display_name: "Node.js",
        archive_name: "node.zip",
        entry_windows: "node.exe",
        entry_unix: "bin/node",
    },
    EmbeddedRuntimeSpec {
        id: "python",
        display_name: "Python",
        archive_name: "python.zip",
        entry_windows: "python.exe",
        entry_unix: "bin/python3",
    },
];

/// ripgrep 二进制名（单文件直接放归档目录，无需解压）。
const RG_ENTRY: &str = if cfg!(target_os = "windows") {
    "rg.exe"
} else {
    "rg"
};

/// 运行时安装根目录：`<data_dir>/runtimes`。
pub fn runtime_root(data_dir: &Path) -> PathBuf {
    data_dir.join(RUNTIMES_DIR_NAME)
}

/// Node.js 运行时目录：`<data_dir>/runtimes/node`。
pub fn node_runtime_dir(data_dir: &Path) -> PathBuf {
    runtime_root(data_dir).join("node")
}

/// Python 运行时目录：`<data_dir>/runtimes/python`。
pub fn python_runtime_dir(data_dir: &Path) -> PathBuf {
    runtime_root(data_dir).join("python")
}

fn runtime_target_dir(data_dir: &Path, runtime: &EmbeddedRuntimeSpec) -> PathBuf {
    runtime_root(data_dir).join(runtime.id)
}

fn runtime_entry_path(runtime: &EmbeddedRuntimeSpec, base_dir: &Path) -> PathBuf {
    let entry = if cfg!(target_os = "windows") {
        runtime.entry_windows
    } else {
        runtime.entry_unix
    };
    base_dir.join(entry)
}

fn runtime_entry_exists(runtime: &EmbeddedRuntimeSpec, base_dir: &Path) -> bool {
    runtime_entry_path(runtime, base_dir).exists()
}

/// 运行时入口可执行文件路径：已就绪（entry 存在）才返回 `Some`。
fn runtime_executable(data_dir: &Path, runtime: &EmbeddedRuntimeSpec) -> Option<PathBuf> {
    let path = runtime_entry_path(runtime, &runtime_target_dir(data_dir, runtime));
    path.exists().then_some(path)
}

/// 解压并安装全部内嵌运行时（幂等，后台调用，不阻塞服务启动）。
///
/// 归档目录不存在时静默跳过（如 cargo run 直跑开发场景，可设 `AVA_RUNTIMES_DIR`
/// 指向 `ava-app/src-tauri/resources/runtimes`）；单个运行时失败仅告警，不影响其余。
pub async fn ensure_installed(data_dir: &Path) {
    let data_dir = data_dir.to_path_buf();
    let result = tokio::task::spawn_blocking(move || install_all(&data_dir)).await;
    match result {
        Ok(Ok(())) => tracing::info!("embedded runtimes ensured"),
        Ok(Err(error)) => tracing::warn!("embedded runtime install failed: {error}"),
        Err(error) => tracing::warn!("embedded runtime install task panicked: {error}"),
    }
}

fn install_all(data_dir: &Path) -> Result<(), String> {
    let Some(archive_dir) = resolve_archive_dir() else {
        tracing::info!("embedded runtime archives not found, skipping install");
        return Ok(());
    };
    let root = runtime_root(data_dir);
    fs::create_dir_all(&root).map_err(|e| format!("create runtime root failed: {e}"))?;

    for runtime in EMBEDDED_RUNTIMES.iter() {
        if let Err(error) = ensure_runtime_installed(data_dir, &archive_dir, runtime) {
            tracing::warn!(
                "embedded runtime '{}' install failed: {error}",
                runtime.display_name
            );
        }
    }
    Ok(())
}

/// 定位运行时归档目录：`AVA_RUNTIMES_DIR` → exe 同目录 → cwd。
fn resolve_archive_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("AVA_RUNTIMES_DIR") {
        let candidate = PathBuf::from(dir);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    // 边车可执行文件同目录（生产 Tauri 资源目录 / dev 的 src-tauri/resources）。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(sibling) = exe.parent().map(|d| d.join(RUNTIMES_DIR_NAME)) {
            if sibling.is_dir() {
                return Some(sibling);
            }
        }
    }
    // 当前工作目录（开发模式）。
    if let Ok(cwd) = std::env::current_dir() {
        let candidate = cwd.join(RUNTIMES_DIR_NAME);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    None
}

/// ripgrep 可执行文件路径：单文件随包分发在归档目录（无需解压），存在才返回。
pub fn rg_executable() -> Option<PathBuf> {
    let path = resolve_archive_dir()?.join(RG_ENTRY);
    path.is_file().then_some(path)
}

/// 启动早期把运行时归档目录前插到当前进程 PATH（进程级一次前插即覆盖全部
/// 子进程——RunShell / 终端 / 脚本工具均可按名字调用 `rg`）。须在并发展开前调用，
/// 重复调用幂等；归档目录不存在时静默跳过。
pub fn prepend_search_path() {
    let Some(dir) = resolve_archive_dir() else {
        return;
    };
    let Ok(current) = std::env::var("PATH") else {
        return;
    };
    let separator = if cfg!(target_os = "windows") {
        ";"
    } else {
        ":"
    };
    let candidate = dir.to_string_lossy();
    if current.split(separator).any(|p| p == candidate) {
        return;
    }
    std::env::set_var("PATH", format!("{candidate}{separator}{current}"));
    tracing::debug!("prepended runtime dir to PATH: {}", dir.display());
}

fn ensure_runtime_installed(
    data_dir: &Path,
    archive_dir: &Path,
    runtime: &EmbeddedRuntimeSpec,
) -> Result<(), String> {
    let target_dir = runtime_target_dir(data_dir, runtime);
    // 幂等：入口已存在则跳过，避免每次启动重复解压约 38MB 归档。
    if runtime_entry_exists(runtime, &target_dir) {
        return Ok(());
    }
    let archive_path = archive_dir.join(runtime.archive_name);
    if !archive_path.is_file() {
        return Err(format!("archive not found: {}", archive_path.display()));
    }

    let staging_root = runtime_root(data_dir).join(".staging");
    fs::create_dir_all(&staging_root).map_err(|e| format!("create staging dir failed: {e}"))?;
    let stamp = chrono::Utc::now().timestamp_millis();
    let staging_dir = staging_root.join(format!("{}-{stamp}", runtime.id));
    let backup_dir = staging_root.join(format!("{}-backup-{stamp}", runtime.id));
    let _ = fs::remove_dir_all(&staging_dir);
    let _ = fs::remove_dir_all(&backup_dir);

    extract_archive(&archive_path, &staging_dir)?;
    let prepared_dir = detect_runtime_root_dir(runtime, &staging_dir)?;
    // Unix 兜底：入口条目未携带执行位（如 Windows 制包的 zip 常见缺省）时补齐。
    #[cfg(unix)]
    ensure_entry_executable(&runtime_entry_path(runtime, &prepared_dir));

    // 原子交换：旧目录先挪到 backup，新目录就位，失败回滚。
    if target_dir.exists() {
        fs::rename(&target_dir, &backup_dir)
            .map_err(|e| format!("backup existing runtime dir failed: {e}"))?;
    }
    if let Err(error) = fs::rename(&prepared_dir, &target_dir) {
        if backup_dir.exists() {
            let _ = fs::rename(&backup_dir, &target_dir);
        }
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(format!(
            "install runtime '{}' failed: {error}",
            runtime.display_name
        ));
    }

    let _ = fs::remove_dir_all(&backup_dir);
    let _ = fs::remove_dir_all(&staging_dir);
    tracing::info!(
        "embedded runtime '{}' installed to {}",
        runtime.display_name,
        target_dir.display()
    );
    Ok(())
}

/// 解压 zip 归档到目标目录（条目路径经 `enclosed_name()` 校验，防逃逸）。
fn extract_archive(archive_path: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("create extract dir failed: {e}"))?;
    let file = fs::File::open(archive_path)
        .map_err(|e| format!("open archive '{}' failed: {e}", archive_path.display()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("read zip archive failed: {e}"))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("read zip entry {idx} failed: {e}"))?;
        let Some(relative_path) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dst.join(relative_path);
        if should_skip_entry(&out_path) {
            continue;
        }
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| {
                format!(
                    "create dir for zip entry '{}' failed: {e}",
                    out_path.display()
                )
            })?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "create parent for zip entry '{}' failed: {e}",
                    out_path.display()
                )
            })?;
        }
        let mut out_file = fs::File::create(&out_path).map_err(|e| {
            format!(
                "create file for zip entry '{}' failed: {e}",
                out_path.display()
            )
        })?;
        std::io::copy(&mut entry, &mut out_file)
            .map_err(|e| format!("extract zip entry '{}' failed: {e}", out_path.display()))?;
        // Unix 平台恢复 zip 条目的权限位（如 bin/node 0755），否则解压出的
        // 可执行文件不可直接运行。mode 为 0（Windows 制包的 zip 常见缺省）时
        // 跳过，交由 ensure_entry_executable 对运行时入口兜底补执行位。
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            if mode & 0o111 != 0 {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

/// Unix 下对运行时入口兜底补执行位（归档未携带权限位时保底可运行）。
#[cfg(unix)]
fn ensure_entry_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    let mut permissions = metadata.permissions();
    if permissions.mode() & 0o111 == 0 {
        permissions.set_mode(permissions.mode() | 0o755);
        let _ = fs::set_permissions(path, permissions);
    }
}

/// 跳过 Windows 超长路径条目（便携 Python 深层 site-packages 可能超 MAX_PATH）。
fn should_skip_entry(out_path: &Path) -> bool {
    #[cfg(windows)]
    {
        out_path.as_os_str().len() >= MAX_ENTRY_PATH_LEN
    }
    #[cfg(not(windows))]
    {
        let _ = out_path;
        false
    }
}

/// 识别解压后的运行时根目录：入口在解压根（嵌入版布局），或唯一含入口的
/// 一级子目录（官方发行包外层带版本号目录的布局）。
fn detect_runtime_root_dir(
    runtime: &EmbeddedRuntimeSpec,
    extracted_dir: &Path,
) -> Result<PathBuf, String> {
    if runtime_entry_exists(runtime, extracted_dir) {
        return Ok(extracted_dir.to_path_buf());
    }

    let mut matching_dirs: Vec<PathBuf> = fs::read_dir(extracted_dir)
        .map_err(|e| format!("read extracted dir failed: {e}"))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && runtime_entry_exists(runtime, path))
        .collect();

    if matching_dirs.len() == 1 {
        return Ok(matching_dirs.remove(0));
    }

    let entry = if cfg!(target_os = "windows") {
        runtime.entry_windows
    } else {
        runtime.entry_unix
    };
    Err(format!(
        "runtime '{}' missing entry '{entry}' after extraction (top-level or single wrapped folder required)",
        runtime.display_name
    ))
}

/// 系统提示词「内置运行时」分节（cached）：Node 与 Python 均就绪才返回 `Some`，
/// 否则 `None` 不注入（安装后台完成后下一轮构建自然生效）。
///
/// 文案：告知运行时目录与绝对路径调用方式，
/// 明确内部终端不自动注入 PATH。
pub fn runtimes_info_section(data_dir: &Path) -> Option<String> {
    let node_exec = runtime_executable(data_dir, &EMBEDDED_RUNTIMES[0])?;
    let python_exec = runtime_executable(data_dir, &EMBEDDED_RUNTIMES[1])?;
    let root = runtime_root(data_dir);
    let node_dir = node_runtime_dir(data_dir);
    let python_dir = python_runtime_dir(data_dir);
    // ripgrep：单文件随包分发，已前插到内部终端 PATH。
    let rg_note = rg_executable()
        .map(|rg| {
            format!(
                r#"## Search (ripgrep)

`rg` (ripgrep) is bundled and already on the internal terminal's PATH. Prefer it over `grep`/`findstr` for code and text search. Absolute path: `{rg_path}`
"#,
                rg_path = rg.display()
            )
        })
        .unwrap_or_default();
    // PATH 拼接示例按平台给出（Windows PowerShell / Unix shell）。
    let path_hint = if cfg!(target_os = "windows") {
        format!(
            r#"2. To call `node` / `npm` / `npx` / `python` by name, prepend the runtime directory to the current command's PATH first (PowerShell): `$env:PATH = "{node_dir};" + $env:PATH`"#,
            node_dir = node_dir.display()
        )
    } else {
        format!(
            r#"2. To call `node` / `npm` / `npx` / `python3` by name, prepend the runtime directory to the current command's PATH first (bash/zsh): `export PATH="{node_dir}/bin:$PATH"`"#,
            node_dir = node_dir.display()
        )
    };
    Some(format!(
        r#"# Embedded runtimes

Ava bundles portable Node.js and Python runtimes, installed under `{root}`:
- Node runtime directory: `{node_dir}`
- Python runtime directory: `{python_dir}`

## Usage

1. The internal terminal does NOT add these runtimes to PATH automatically. Prefer invoking the executables by absolute path:
   - Node: `{node_exec}`
   - Python: `{python_exec}`
{path_hint}
3. These runtimes are for Ava internal tasks, script execution and toolchain use only. Do not assume the system-wide PATH already contains them.

{rg_note}"#,
        root = root.display(),
        node_dir = node_dir.display(),
        python_dir = python_dir.display(),
        node_exec = node_exec.display(),
        python_exec = python_exec.display(),
        rg_note = rg_note,
    ))
}

#[cfg(test)]
#[path = "runtimes_tests.rs"]
mod tests;
