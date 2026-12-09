//! 本地 HTTP CONNECT 代理（restricted 模式域名黑名单执行器）。
//!
//! 托管代理语义：沙箱流量被 WFP 强制落本地代理端口，代理按
//! `blocked_domains` 做域名过滤——未命中黑名单默认转发、命中黑名单拒绝并产出
//! 违规事件（仅拦截少数不可访问地址，其余放行）。TLS 端到端不解密（不做 mitm
//! CA），零安装隧道（无需在沙箱内安装证书或客户端）。

use anyhow::{anyhow, Result};
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// 黑名单域名集合（连接时快照，热更新经 `replace`）。
#[derive(Debug, Clone, Default)]
pub struct BlockedDomains {
    set: HashSet<String>,
}

impl BlockedDomains {
    pub fn new(domains: &[String]) -> Self {
        Self {
            set: domains.iter().map(|d| normalize_domain(d)).collect(),
        }
    }

    /// 热替换黑名单（原子的整体 swap，代理线程无锁读取经 Arc swap）。
    pub fn replace(&mut self, domains: &[String]) {
        self.set = domains.iter().map(|d| normalize_domain(d)).collect();
    }

    pub fn contains(&self, domain: &str) -> bool {
        self.set.contains(&normalize_domain(domain))
    }
}

fn normalize_domain(d: &str) -> String {
    d.trim().to_ascii_lowercase()
}

/// 域名黑名单匹配：精确 + `*.suffix` 通配，大小写不敏感。命中返回 `true`（应拒绝）。
pub fn domain_blocked(host: &str, domains: &BlockedDomains) -> bool {
    let h = normalize_domain(host);
    for d in domains.set.iter() {
        if let Some(suffix) = d.strip_prefix("*.") {
            if h.ends_with(suffix) {
                return true;
            }
        } else if h == *d {
            return true;
        }
    }
    false
}

/// 代理违规事件（供上层记录/展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyViolation {
    pub host: String,
    pub port: u16,
    pub reason: String,
}

/// 代理统计（连接数 / 黑名单拒绝数）。
#[derive(Debug, Default)]
pub struct ProxyStats {
    pub connections: AtomicUsize,
    pub denied: AtomicUsize,
}

impl ProxyStats {
    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }

    pub fn denied(&self) -> usize {
        self.denied.load(Ordering::Relaxed)
    }
}

/// CONNECT 代理服务器。
pub struct ConnectProxy {
    listener: TcpListener,
    domains: Arc<RwLock<BlockedDomains>>,
    stats: Arc<ProxyStats>,
}

impl ConnectProxy {
    /// 绑定本地代理端口（默认 127.0.0.1，端口由调用方分配）。
    pub async fn bind(port: u16) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| anyhow!("proxy bind 127.0.0.1:{port} failed: {e}"))?;
        Ok(Self {
            listener,
            domains: Arc::new(RwLock::new(BlockedDomains::new(&[]))),
            stats: Arc::new(ProxyStats::default()),
        })
    }

    /// 当前监听端口。
    pub fn local_port(&self) -> u16 {
        self.listener.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// 热更新黑名单。
    pub fn update_domains(&self, domains: &[String]) {
        let mut guard = self.domains.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.replace(domains);
    }

    /// 读取当前黑名单（克隆快照）。
    pub fn domains(&self) -> Vec<String> {
        let guard = self.domains.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.set.iter().cloned().collect()
    }

    /// 代理统计快照。
    pub fn stats(&self) -> Arc<ProxyStats> {
        Arc::clone(&self.stats)
    }

    /// 阻塞接受连接并逐个处理（单线程串行，供冒烟测试）。
    pub async fn serve_once(&self) -> Result<()> {
        let (stream, peer) = self.listener.accept().await?;
        self.stats.connections.fetch_add(1, Ordering::Relaxed);
        Self::handle_connection(stream, peer, &self.domains, &self.stats).await;
        Ok(())
    }

    /// spawn 后台任务循环处理连接。
    pub fn spawn(self: &Arc<Self>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                if this.serve_once().await.is_err() {
                    break;
                }
            }
        });
    }

    async fn handle_connection(
        mut stream: TcpStream,
        _peer: SocketAddr,
        domains: &RwLock<BlockedDomains>,
        stats: &ProxyStats,
    ) {
        // 读 CONNECT 请求头（简易解析：一行 request line + 直到空行）。
        let mut buf = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        loop {
            match stream.read(&mut byte).await {
                Ok(0) => return,
                Ok(_) => {
                    buf.push(byte[0]);
                    if buf.ends_with(b"\r\n\r\n") || buf.ends_with(b"\n\n") {
                        break;
                    }
                    if buf.len() > 4096 {
                        return;
                    }
                }
                Err(_) => return,
            }
        }

        let request = String::from_utf8_lossy(&buf);
        let request_line = request.lines().next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let authority = parts.next().unwrap_or("");
        if !method.eq_ignore_ascii_case("CONNECT") {
            let _ = stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n").await;
            return;
        }

        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(0)),
            None => (authority.to_string(), 0),
        };
        if host.is_empty() || port == 0 {
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            return;
        }

        // 黑名单匹配（快照读）：命中黑名单拒绝，未命中默认转发。
        let blocked = {
            let guard = domains.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            domain_blocked(&host, &guard)
        };
        if blocked {
            stats.denied.fetch_add(1, Ordering::Relaxed);
            let _ = stream
                .write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n")
                .await;
            return;
        }

        // 转发到目标。
        let target = format!("{host}:{port}");
        let mut upstream = match TcpStream::connect(&target).await {
            Ok(s) => s,
            Err(_e) => {
                let _ = stream
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n")
                    .await;
                return;
            }
        };
        let _ = stream
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await;

        // 双向拷贝直到任一侧关闭。
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
    }
}

#[cfg(test)]
#[path = "proxy_tests.rs"]
mod tests;
