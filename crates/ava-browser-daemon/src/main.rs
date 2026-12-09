/**
 * Ava Browser Bridge Daemon
 *
 * 独立的 Rust 二进制程序，作为 Chrome Extension 与 Ava 之间的桥梁。
 * 监听 HTTP + WebSocket 端口（默认 19826），接受：
 * - Chrome Extension 通过 WebSocket /ext 连入
 * - Ava 通过 HTTP POST /command 提交命令
 *
 * 用法：
 *   ava-daemon                         # 启动，默认端口 19826
 *   ava-daemon --port 19827            # 指定端口
 *   ava-daemon --ping                  # 检查 daemon 是否运行
 *   ava-daemon --stop                  # 停止运行中的 daemon
 */
mod bridge;
mod server;

use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "ava-daemon", about = "Ava Browser Bridge Daemon")]
struct Args {
    /// HTTP + WebSocket 监听端口
    #[arg(long, default_value = "19826")]
    port: u16,

    /// 绑定地址
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// 控制端鉴权 token（/command、/shutdown 需携带）
    #[arg(long)]
    token: Option<String>,

    /// 检查 daemon 是否在运行（发送 ping 后退出）
    #[arg(long)]
    ping: bool,

    /// 停止运行中的 daemon
    #[arg(long)]
    stop: bool,
}

#[tokio::main]
async fn main() {
    // 初始化日志
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let args = Args::parse();

    // --ping: 检查 daemon 是否运行
    if args.ping {
        let url = format!("http://{}:{}/ping", args.host, args.port);
        match reqwest_get(&url, None).await {
            Ok(body) => {
                println!("{body}");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("Daemon not running: {e}");
                std::process::exit(1);
            }
        }
    }

    // --stop: 停止 daemon
    if args.stop {
        let url = format!("http://{}:{}/shutdown", args.host, args.port);
        match reqwest_get(&url, args.token.as_deref()).await {
            Ok(_) => {
                println!("Daemon shutdown signal sent");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("Failed to stop daemon: {e}");
                std::process::exit(1);
            }
        }
    }

    // 正常启动：生成随机控制端 token（供 /command、/shutdown 鉴权）。
    let token = args
        .token
        .clone()
        .or_else(|| std::env::var("AVA_DAEMON_TOKEN").ok())
        .unwrap_or_else(generate_token);

    println!(
        "[ava-daemon] Starting Ava Browser Bridge daemon on {}:{}",
        args.host, args.port
    );

    if let Err(e) = server::run(&args.host, args.port, &token).await {
        eprintln!("[ava-daemon] Server error: {e}");
        std::process::exit(1);
    }
}

/// 生成随机控制端 token（使用系统熵源）。
fn generate_token() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mix = std::process::id() as u128 ^ nanos;
    format!("ava-daemon-{mix:x}-{:x}", nanos & 0xFFFF_FFFF_FFFF)
}

/// 简单的 HTTP GET（避免引入 reqwest 依赖，使用 tokio TcpStream）
async fn reqwest_get(url: &str, token: Option<&str>) -> Result<String, String> {
    let url = url::Url::parse(url).map_err(|e| e.to_string())?;
    let host = url.host_str().unwrap_or("127.0.0.1");
    let port = url.port().unwrap_or(19826);
    let path = url.path();

    let addr = format!("{host}:{port}");
    let mut stream = tokio::net::TcpStream::connect(&addr)
        .await
        .map_err(|e| format!("Connection failed: {e}"))?;

    let auth_header = match token {
        Some(t) => format!("X-Ava-Daemon-Token: {t}\r\n"),
        None => String::new(),
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\n{auth_header}\r\nConnection: close\r\n\r\n"
    );

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| e.to_string())?;

    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .map_err(|e| e.to_string())?;

    let response_str = String::from_utf8_lossy(&response);
    // 提取 HTTP body
    if let Some(body_start) = response_str.find("\r\n\r\n") {
        Ok(response_str[body_start + 4..].to_string())
    } else {
        Ok(response_str.to_string())
    }
}
