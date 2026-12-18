//! ava-server 边车拉起/守护（薄壳 spawn）。
//!
//! 职责：
//! 1. 定位 `ava-server` 二进制（开发态 `<src-tauri>/resources`，打包态 resource_dir）。
//! 2. 以固定端口（默认 8765，与前端默认端点一致）spawn 子进程，注入环境变量：
//!    - `AVA_SERVER_HOST=127.0.0.1`、`AVA_SERVER_PORT=<port>`
//!    - `AVA_EXTRA_ALLOWED_ORIGINS`（扩展 Origin 白名单，按优先级从配置解析，
//!      不写死在代码里，见 [`resolve_extra_origins`]）。
//!    - 继承父环境（`AVA_HOME` / provider 密钥等穿透）。
//! 3. 输出重定向到 `<data_dir>/logs/ava-server.log`（每次启动滚动为 `.old`）。
//! 4. 退出清理（`RunEvent::ExitRequested` / `Exit` 时 kill 子进程）。

use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use tauri::AppHandle;
// `Manager` 仅 release 态 `resolve_binary_path` 的 `app.path()` 需要。
#[cfg(not(debug_assertions))]
use tauri::Manager;

/// 边车默认端口（与前端 `client.ts` / `events.ts` 的默认端点一致）。
pub const DEFAULT_PORT: u16 = 8765;

/// 优雅退出超时：请求 `/v1/browser/shutdown` 后等待 ava-server 自行退出的最长时间。
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);

/// Windows：为子进程隐藏控制台窗口（对应 `CREATE_NO_WINDOW`）。
///
/// release 态 ava-app 是 GUI 子系统进程，缺省 spawn 控制台子进程时 Windows 会为
/// 其新建控制台窗口，且实测会在 conhost 握手阶段死锁（见 `start` 内注释）。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 额外放行 Origin 的配置文件名（相对数据目录 / 分发资源目录）。
///
/// 背景：浏览器扩展 Side Panel 直连 ava-server 需要精确 Origin 白名单。扩展
/// manifest 经 `key` 固定 ID，但 ID 的推导随内核实现 / 分发渠道可能变化，因此
/// 白名单值不写死在代码里，运行期按 [`resolve_extra_origins`] 的优先级解析。
const EXTRA_ORIGINS_FILE: &str = "extra-allowed-origins.list";

/// 边车运行状态（进程句柄 + 端口）。
pub struct Sidecar {
    child: Mutex<Option<Child>>,
    port: u16,
}

impl Sidecar {
    pub fn new(port: u16) -> Self {
        Self {
            child: Mutex::new(None),
            port,
        }
    }

    /// 启动边车。若已运行则直接返回。
    pub fn start(&self, app: &AppHandle) -> Result<(), String> {
        let mut guard = self.child.lock().map_err(|_| "sidecar lock poisoned".to_string())?;
        if let Some(child) = guard.as_mut() {
            if child.try_wait().map_err(|e| e.to_string())?.is_none() {
                return Ok(()); // 已在运行
            }
        }

        let binary = normalize_windows_path(resolve_binary_path(app));
        if !binary.exists() {
            return Err(format!(
                "ava-server 边车未找到: {}（请先构建并拷贝到 src-tauri/resources）",
                binary.display()
            ));
        }

        // 日志目录：<data_dir>/logs
        let data_dir = ava_harness::transcript::data_dir();
        let log_dir = data_dir.join("logs");
        fs::create_dir_all(&log_dir).map_err(|e| format!("创建日志目录失败: {e}"))?;
        let log_path = log_dir.join("ava-server.log");
        let old_path = log_dir.join("ava-server.log.old");
        if log_path.exists() {
            let _ = fs::rename(&log_path, &old_path);
        }
        let log_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| format!("打开日志文件失败: {e}"))?;
        let log_clone = log_file.try_clone().map_err(|e| e.to_string())?;

        let mut cmd = Command::new(&binary);
        // Windows：release 态 ava-app 是 GUI 子系统（无控制台），若不加 CREATE_NO_WINDOW，
        // 控制台子进程（ava-server.exe）会申请新控制台并在 conhost 握手阶段死锁
        // // （单线程 / 0 CPU / 日志 0 字节，永不进入 main）。
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.env("AVA_SERVER_HOST", "127.0.0.1");
        cmd.env("AVA_SERVER_PORT", self.port.to_string());
        if let Some(origins) = resolve_extra_origins(app) {
            cmd.env("AVA_EXTRA_ALLOWED_ORIGINS", origins);
        }
        // 继承父进程环境：AVA_HOME / provider 密钥 / 网络代理等穿透到边车。
        cmd.stdout(Stdio::from(log_file));
        cmd.stderr(Stdio::from(log_clone));

        let child = cmd
            .spawn()
            .map_err(|e| format!("spawn ava-server 失败: {e}"))?;
        *guard = Some(child);

        eprintln!(
            "[sidecar] ava-server 已启动 pid={} port={} log={}",
            guard.as_ref().map(|c| c.id()).unwrap_or(0),
            self.port,
            log_path.display()
        );
        Ok(())
    }

    /// 停止边车：先请求 ava-server 优雅关闭（其会先停掉 ava-daemon 再自行退出），
    /// 若优雅关闭失败或超时则连同子进程树强制 kill。同步返回，确保调用方（窗口销毁、
    /// 安装更新前的 `stop_sidecar` 命令）观察到返回时安装目录内的 exe 已不再被占用。
    pub fn stop(&self) {
        // 1. 请求 ava-server 优雅关闭（内部先停 ava-daemon，再优雅退出自身）。
        let graceful_ok = request_shutdown(self.port);

        let mut guard = match self.child.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if let Some(mut child) = guard.take() {
            if graceful_ok {
                // 2a. 优雅关闭成功：等待 ava-server 自行退出，超时则强杀兜底。
                let deadline = std::time::Instant::now() + GRACEFUL_SHUTDOWN_TIMEOUT;
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => break, // 已正常退出
                        Ok(None) => {
                            if std::time::Instant::now() >= deadline {
                                eprintln!("[sidecar] ava-server 优雅退出超时，强制 kill");
                                kill_process_tree(child.id());
                                let _ = child.kill();
                                let _ = child.wait();
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Err(_) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                    }
                }
            } else {
                // 2b. 优雅关闭失败：连同子进程树一起强杀。ava-daemon 由 ava-server
                // spawn，单独 kill ava-server 会让它成为孤儿进程并继续占用安装目录内的
                // exe，导致后续安装器覆盖文件失败（安装中止）。
                eprintln!("[sidecar] ava-server 优雅关闭失败，强制 kill");
                kill_process_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        // 3. 兜底清理系统内残留的孤儿边车（仅 release 态，见 kill_orphan_sidecars）。
        #[cfg(windows)]
        kill_orphan_sidecars();
        eprintln!("[sidecar] ava-server 已停止");
    }
}

/// 终止指定进程及其全部后代进程（Windows 走 `taskkill /T`）。
///
/// ava-daemon 由 ava-server spawn，二者都位于安装目录内；只终止 ava-server 会让
/// ava-daemon 成为孤儿并继续持有 exe 文件句柄，导致 NSIS 安装器无法覆盖文件。
/// 非 Windows 平台无需处理：ava-daemon 与 ava-server 同为 Tokio 子进程，
/// ava-server 退出时由 ava-server 自身的 browser 控制服务先行停止。
#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(windows))]
fn kill_process_tree(_pid: u32) {}

/// 按映像名清理系统内残留的边车孤儿进程（仅 release 态生效）。
///
/// 背景：此前会话崩溃/被杀遗留的孤儿 `ava-server.exe` / `ava-daemon.exe` 不属于
/// 本进程树，上面的 child 处理覆盖不到；它们会继续占用安装目录内的 exe，导致
/// 更新安装器覆盖文件失败、安装中止。`stop()` 在安装更新前被调用（`stop_sidecar`
/// 命令），此处按映像名全量兜底清理，确保 NSIS 覆盖文件时不再有占用。
/// dev 态直接跳过：避免误杀其他工作区正在调试的边车实例。
#[cfg(windows)]
fn kill_orphan_sidecars() {
    if cfg!(debug_assertions) {
        return;
    }
    for image in ["ava-server.exe", "ava-daemon.exe"] {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", image])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 请求 ava-server 优雅关闭：POST `/v1/browser/shutdown`。
///
/// ava-server 在该接口内先停止 ava-daemon，再触发自身优雅退出。返回是否成功发出
/// 请求且服务端确认接受（`ok: true`）。网络层失败 / 非 2xx / 返回 `ok: false`
/// （如 daemon 停止失败）均视为失败，由调用方决定是否强制 kill。
fn request_shutdown(port: u16) -> bool {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let addr = format!("127.0.0.1:{port}");
    let mut stream = match TcpStream::connect(&addr) {
        Ok(s) => s,
        Err(_) => return false, // 边车未运行
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let request = format!(
        "POST /v1/browser/shutdown HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = String::new();
    if stream.read_to_string(&mut response).is_err() {
        return false;
    }
    // 仅接受 2xx，且响应体 JSON 的 `ok` 字段为 true（axum 序列化为紧凑格式 `{"ok":true,...}`）。
    if !response.starts_with("HTTP/1.1 2") {
        return false;
    }
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or(&response);
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("ok").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// 定位 ava-server 二进制。
///
/// - 开发态（debug_assertions）：`<src-tauri>/resources/ava-server[.exe]`。
/// - 打包态：`resource_dir()/ava-server[.exe]`（与 tauri.conf.json 的 bundle.resources 一致）。
fn resolve_binary_path(app: &AppHandle) -> PathBuf {
    let exe_name = if cfg!(windows) { "ava-server.exe" } else { "ava-server" };

    #[cfg(debug_assertions)]
    {
        let _ = app;
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources").join(exe_name)
    }

    #[cfg(not(debug_assertions))]
    {
        app.path()
            .resource_dir()
            .unwrap_or_default()
            .join(exe_name)
    }
}

/// 剥离扩展路径前缀（`\\?\C:\...` / `\\?\UNC\server\share`），还原普通 Win32 路径。
///
/// Tauri 的 `resource_dir()` 内部经 `canonicalize` 返回 `\\?\` 扩展前缀路径。该前缀
/// 传入 `CreateProcessW` 的 `lpApplicationName` 合法但不常规（早期 0.4.0 排障时的
/// 挂起现象实为新建控制台死锁所致，见 `start` 内注释）；这里统一归一化，保证
/// 子进程路径与命令行展示、日志输出一致。
fn normalize_windows_path(path: PathBuf) -> PathBuf {
    let s = path.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// 解析注入给 ava-server 的 `AVA_EXTRA_ALLOWED_ORIGINS` 值。
///
/// 优先级（高 → 低）：
/// 1. 父进程已显式设置该环境变量（开发调试 / 高级用户覆盖）→ 返回 `None`，
///    不注入（子进程自动继承父值）；
/// 2. 数据目录 `<data_dir>/extra-allowed-origins.list`（用户可编辑的本地配置）；
/// 3. 分发资源目录下的同名文件（随包默认值，见 tauri.conf.json bundle.resources）；
/// 4. 均无有效条目 → `None`（ava-server 维持默认门禁行为，扩展直连将 403）。
fn resolve_extra_origins(app: &AppHandle) -> Option<String> {
    #[cfg(debug_assertions)]
    let _ = app; // debug 态资源目录经 CARGO_MANIFEST_DIR 解析，不使用 app
    if std::env::var("AVA_EXTRA_ALLOWED_ORIGINS")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        return None;
    }

    let mut candidates = vec![ava_harness::transcript::data_dir().join(EXTRA_ORIGINS_FILE)];
    #[cfg(debug_assertions)]
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join(EXTRA_ORIGINS_FILE),
    );
    #[cfg(not(debug_assertions))]
    if let Ok(dir) = app.path().resource_dir() {
        candidates.push(dir.join("resources").join(EXTRA_ORIGINS_FILE));
    }

    candidates
        .iter()
        .find_map(|path| fs::read_to_string(path).ok().and_then(|c| parse_extra_origins(&c)))
}

/// 解析白名单文件内容：每行一个精确 Origin，`#` 注释与空行忽略。
/// 无有效条目返回 `None`。
fn parse_extra_origins(content: &str) -> Option<String> {
    let origins: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    (!origins.is_empty()).then(|| origins.join(","))
}

/// 等待边车端口就绪（轮询 TCP 连接，最多约 timeout 秒）。
pub fn wait_ready(port: u16, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{normalize_windows_path, parse_extra_origins};
    use std::path::PathBuf;

    #[test]
    fn parses_lines_ignoring_comments_and_blank() {
        let content = "# 注释行\n\n  chrome-extension://abc  \nhttps://example.com\n";
        assert_eq!(
            parse_extra_origins(content).as_deref(),
            Some("chrome-extension://abc,https://example.com")
        );
    }

    #[test]
    fn returns_none_when_no_valid_entry() {
        assert_eq!(
            parse_extra_origins("# 只有注释"),
            None
        );
    }

    #[test]
    fn normalizes_extended_path_prefixes() {
        // resource_dir() 经 canonicalize 返回 `\\?\` 前缀，统一归一化保证路径形态一致。
        assert_eq!(
            normalize_windows_path(PathBuf::from(r"\\?\C:\Program Files\ava-app\ava-server.exe")),
            PathBuf::from(r"C:\Program Files\ava-app\ava-server.exe")
        );
        assert_eq!(
            normalize_windows_path(PathBuf::from(r"\\?\UNC\server\share\ava-server.exe")),
            PathBuf::from(r"\\server\share\ava-server.exe")
        );
        // 普通路径原样保留。
        assert_eq!(
            normalize_windows_path(PathBuf::from(r"C:\Program Files\ava-app\ava-server.exe")),
            PathBuf::from(r"C:\Program Files\ava-app\ava-server.exe")
        );
    }
}
