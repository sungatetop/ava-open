//! 浏览器控制服务：管理 `ava-daemon` 进程生命周期，并通过 HTTP 向其发送浏览器控制命令。
//!
//! 架构：
//! - ava-daemon 为独立二进制（`ava-browser-daemon` crate），监听 `127.0.0.1:19826`。
//! - Chrome Extension 通过 WebSocket `/ext` 连入 daemon。
//! - 本服务通过 HTTP `/command` 向 daemon 提交命令，由 daemon 转发给扩展执行。
//!
//! 本服务不依赖 tauri，作为 ava-server 的纯 Rust 模块，便于独立测试与复用。
//!
//! 启停控制：唯一控制点是 `app-settings.json` 的 `browser.enabled` 开关（经
//! [`crate::app_settings::AppSettings`] 注入）。开启时 daemon 随 ava-server 自动
//! 拉起（`main` 启动期）并在工具调用时按需重拉；关闭时 daemon 停止且工具被门禁
//! 拒绝。后续可考虑将 daemon 能力并入 ava-server 进程内，消除独立二进制分发。

use ava_harness::transcript::UserPartition;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::process::Child;
use tokio::sync::Mutex as AsyncMutex;

use crate::app_settings::AppSettings;
use crate::secrets::SecretStore;

/// SecretStore 中 daemon 控制端 token 的键名。
const DAEMON_TOKEN_KEY: &str = "browser-daemon-token";

/// 默认 daemon 端口。
pub const DEFAULT_DAEMON_PORT: u16 = 19826;

/// UX D7：多实例时 daemon 端口按 ava-server 端口偏移派生（`AVA_SERVER_PORT`
/// 缺省 8765 → 19826，8766 → 19827 …），避免各实例固定抢占 19826 互相冲突。
/// server 端口低于缺省值时保持基准端口（saturating 防下溢）。
pub fn daemon_port_for(server_port: u16) -> u16 {
    DEFAULT_DAEMON_PORT.saturating_add(server_port.saturating_sub(8765))
}

/// Daemon 状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub running: bool,
    pub pid: Option<u32>,
    pub port: u16,
    pub extension_connected: bool,
    pub extension_version: Option<String>,
}

/// Daemon 命令结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonCommandResult {
    pub ok: bool,
    pub data: Option<serde_json::Value>,
    pub error: Option<String>,
}

/// 浏览器控制服务。
pub struct BrowserControlService {
    /// 子进程句柄。
    child: AsyncMutex<Option<Child>>,
    /// daemon 端口。
    port: u16,
    /// HTTP client。
    http_client: reqwest::Client,
    /// daemon 二进制路径。
    daemon_path: AsyncMutex<Option<PathBuf>>,
    /// daemon 控制端鉴权 token（启动时生成并传给 daemon，请求时携带）。
    token: String,
    /// 应用设置（读取 `browser.enabled` 开关；测试/未注入时视为开启）。
    settings: Mutex<Option<AppSettings>>,
}

impl BrowserControlService {
    pub fn new(port: u16) -> Self {
        Self {
            child: AsyncMutex::new(None),
            port,
            http_client: reqwest::Client::new(),
            daemon_path: AsyncMutex::new(None),
            token: generate_token(),
            settings: std::sync::Mutex::new(None),
        }
    }

    /// 注入应用设置（启动装配时调用一次；读取 `browser.enabled` 开关）。
    pub fn with_settings(self, settings: AppSettings) -> Self {
        *self
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(settings);
        self
    }

    /// 注入持久化的控制端 token（启动装配时调用一次）。
    pub fn with_token(mut self, token: String) -> Self {
        self.token = token;
        self
    }

    /// 浏览器控制功能是否开启（`browser.enabled` 开关；未注入设置时视为开启）。
    pub fn enabled(&self) -> bool {
        self.settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(AppSettings::browser_enabled)
            .unwrap_or(true)
    }

    /// 依据环境变量解析 daemon 二进制路径。
    ///
    /// 优先级：
    /// 1. `AVA_DAEMON_PATH` 显式指定；
    /// 2. 当前可执行文件同目录下的 `ava-daemon[.exe]`（生产/边车模式）；
    /// 3. 当前工作目录下的 `ava-daemon[.exe]`（开发模式）。
    fn resolve_daemon_path() -> PathBuf {
        if let Ok(p) = std::env::var("AVA_DAEMON_PATH") {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return pb;
            }
        }
        let daemon_name = if cfg!(windows) {
            "ava-daemon.exe"
        } else {
            "ava-daemon"
        };
        // 当前进程同目录（边车二进制目录）。
        if let Ok(exe) = std::env::current_exe() {
            let p = exe.parent().map(|d| d.join(daemon_name));
            if let Some(p) = p {
                if p.exists() {
                    return p;
                }
            }
        }
        // 当前工作目录。
        if let Ok(cwd) = std::env::current_dir() {
            let p = cwd.join(daemon_name);
            if p.exists() {
                return p;
            }
        }
        PathBuf::from(daemon_name)
    }

    /// 启动 daemon。
    ///
    /// 行为约定：
    /// 1. 本服务已持有存活子进程 → 直接返回（幂等）；
    /// 2. 端口被占用（旧实例遗留的孤儿 daemon）→ 以持久化 token 走 `/shutdown`
    ///    优雅回收后重新拉起；回收失败则报错；
    /// 3. 启动后等待 daemon `/ping` 就绪，最多 10 秒。
    ///
    /// 注意：daemon 启动不受 `browser.enabled` 开关控制（开关仅门禁 Agent
    /// 工具调用，见 `browser_control_tools::check_readiness`）。
    pub async fn start(&self) -> Result<u32, String> {
        // 幂等：本服务已 spawn 且子进程仍存活。
        {
            let mut guard = self.child.lock().await;
            if let Some(child) = guard.as_mut() {
                if child.try_wait().map_err(|e| e.to_string())?.is_none() {
                    let pid = child.id().unwrap_or(0);
                    tracing::info!("ava-daemon already running, pid={pid}");
                    return Ok(pid);
                }
            }
        }

        let daemon_path = Self::resolve_daemon_path();
        if !daemon_path.exists() {
            return Err(format!("ava-daemon binary not found at: {daemon_path:?}"));
        }

        // 端口被占用：旧实例遗留的孤儿 daemon，凭持久化 token 优雅回收。
        if Self::is_port_in_use(self.port).await {
            tracing::info!(
                "Port {} in use, attempting to recover existing daemon",
                self.port
            );
            let _ = self.try_shutdown_http().await;
            for _ in 0..15usize {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if !Self::is_port_in_use(self.port).await {
                    break;
                }
            }
            if Self::is_port_in_use(self.port).await {
                return Err(format!(
                    "Port {} is in use and could not be recovered (unknown process)",
                    self.port
                ));
            }
        }

        tracing::info!("Starting ava-daemon from: {:?}", daemon_path);

        let mut cmd = tokio::process::Command::new(&daemon_path);
        cmd.arg("--port").arg(self.port.to_string());
        cmd.arg("--token").arg(&self.token);
        cmd.stdout(std::process::Stdio::null());
        cmd.stderr(std::process::Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn ava-daemon: {e}"))?;
        let pid = child.id().unwrap_or(0);
        tracing::info!("ava-daemon started with PID: {}", pid);

        // 等待 daemon 就绪：最多 10 秒（50 * 200ms）。
        let mut ready = false;
        for _ in 0..50usize {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Err(format!(
                        "ava-daemon exited shortly after start (status={}). Port {} may be in use.",
                        status, self.port
                    ));
                }
                Ok(None) => {
                    if self.ping().await {
                        ready = true;
                        break;
                    }
                }
                Err(e) => {
                    tracing::error!("Failed to poll child status: {e}");
                }
            }
        }

        if !ready {
            let _ = child.kill().await;
            return Err(format!(
                "ava-daemon did not become ready within 10 seconds. Check if port {} is available.",
                self.port
            ));
        }

        *self.child.lock().await = Some(child);
        *self.daemon_path.lock().await = Some(daemon_path);

        Ok(pid)
    }

    /// 停止 daemon（优先 HTTP 优雅关闭，失败则强制 kill）。
    pub async fn stop(&self) -> Result<(), String> {
        let _ = self.try_shutdown_http().await;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let child = self.child.lock().await.take();
        if let Some(mut child) = child {
            let _ = child.kill().await;
            tracing::info!("ava-daemon stopped");
        }
        Ok(())
    }

    /// 检查 daemon 是否正在运行。
    pub async fn is_running(&self) -> bool {
        self.ping().await
    }

    /// HTTP ping 检查。
    async fn ping(&self) -> bool {
        let url = format!("http://127.0.0.1:{}/ping", self.port);
        match self
            .http_client
            .get(&url)
            .timeout(std::time::Duration::from_secs(2))
            .send()
            .await
        {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    /// 尝试 HTTP `/shutdown` 优雅关闭。
    async fn try_shutdown_http(&self) -> Result<(), ()> {
        let url = format!("http://127.0.0.1:{}/shutdown", self.port);
        self.http_client
            .get(&url)
            .header("X-Ava-Daemon-Token", &self.token)
            .timeout(std::time::Duration::from_secs(2))
            .send()
            .await
            .map(|_| ())
            .map_err(|_| ())
    }

    /// 检查端口是否被占用。
    async fn is_port_in_use(port: u16) -> bool {
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
    }

    /// 获取 daemon 状态。
    pub async fn status(&self) -> DaemonStatus {
        let running = self.ping().await;
        let (extension_connected, extension_version) = if running {
            let url = format!("http://127.0.0.1:{}/status", self.port);
            match self.http_client.get(&url).send().await {
                Ok(resp) => {
                    if let Ok(json) = resp.json::<serde_json::Value>().await {
                        (
                            json["extensionConnected"].as_bool().unwrap_or(false),
                            json["extensionVersion"]
                                .as_str()
                                .map(std::string::ToString::to_string),
                        )
                    } else {
                        (false, None)
                    }
                }
                Err(_) => (false, None),
            }
        } else {
            (false, None)
        };

        let mut child = self.child.lock().await;
        let mut pid = child.as_ref().and_then(tokio::process::Child::id);
        if !running {
            if let Some(c) = child.as_mut() {
                if let Ok(Some(_)) = c.try_wait() {
                    *child = None;
                    pid = None;
                }
            } else {
                pid = None;
            }
        }

        DaemonStatus {
            running,
            pid,
            port: self.port,
            extension_connected,
            extension_version,
        }
    }

    /// 发送命令给 daemon。
    pub async fn send_command(
        &self,
        action: &str,
        params: serde_json::Value,
    ) -> Result<DaemonCommandResult, String> {
        let url = format!("http://127.0.0.1:{}/command", self.port);
        let body = serde_json::json!({
            "action": action,
            "params": params,
        });

        let resp = self
            .http_client
            .post(&url)
            .header("X-Ava-Daemon-Token", &self.token)
            .json(&body)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| format!("HTTP request failed: {e}"))?;

        let json: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse response: {e}"))?;

        Ok(DaemonCommandResult {
            ok: json["ok"].as_bool().unwrap_or(false),
            data: json["data"].clone().into(),
            error: json["error"].as_str().map(std::string::ToString::to_string),
        })
    }
}

/// 便捷：构造默认端口（19826）的浏览器控制服务。
pub fn default_service() -> Arc<BrowserControlService> {
    Arc::new(BrowserControlService::new(DEFAULT_DAEMON_PORT))
}

/// 生成 daemon 控制端鉴权 token（基于系统熵源）。
fn generate_token() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mix = std::process::id() as u128 ^ nanos;
    format!("ava-daemon-{mix:x}-{:x}", nanos & 0xFFFF_FFFF_FFFF)
}

/// 读取或创建浏览器控制 daemon 的控制端 token（持久化于 SecretStore）。
///
/// token 按安装稳定（而非每次 ava-server 进程启动随机）：旧实例正常退出/被杀
/// 后遗留的孤儿 ava-daemon 持有同一 token，新实例启动时即可凭它走 `/shutdown`
/// 优雅回收（见 [`BrowserControlService::start`] 的端口恢复逻辑），避免 19826
/// 端口被占导致自动启动永久失败。token 仅用于本机回环控制面鉴权。
pub fn load_or_create_daemon_token(partition: &UserPartition, secrets: &mut SecretStore) -> String {
    if let Some(t) = secrets.get_in(partition, DAEMON_TOKEN_KEY) {
        let t = t.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    let token = generate_token();
    if let Err(e) = secrets.set_in(partition, DAEMON_TOKEN_KEY, &token) {
        tracing::warn!("browser control: persist daemon token failed: {e}");
    }
    token
}
