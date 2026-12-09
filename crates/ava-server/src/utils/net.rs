//! 网络辅助：解析对外通告的主机地址。
//!
//! AgentCard 的 `supportedInterfaces[].url` 会被写入广场注册表，供**其他机器**上的
//! 实例回呼。若直接使用监听地址（缺省 `127.0.0.1`），跨机器局域网无法访问——
//! 因此通告地址与监听地址必须分离。

use std::net::IpAddr;

/// 判断地址是否为「仅本机可达」：回环或未指定（`0.0.0.0` / `::`）。
///
/// 这类地址不能写进 AgentCard 供远端回呼。
pub fn is_local_only(host: &str) -> bool {
    match host.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        // 主机名（如 `localhost`）按本机处理；其余域名视为可对外通告。
        Err(_) => host.eq_ignore_ascii_case("localhost"),
    }
}

/// 探测本机对外可达的 IPv4 地址。
///
/// 用 UDP `connect` 让内核按路由表选源地址（不实际发包）；`probe` 为目标
/// `host:port`。探测失败或选出的仍是回环（如探测目标本身在本机）返回 `None`。
pub fn detect_outbound_ipv4(probe: &str) -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(probe).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// 按序尝试多个探测目标，返回第一个非回环结果。
///
/// 单目标不够用：广场常部署在本机（`127.0.0.1:12340`），此时探测只会得到回环，
/// 需要回退到默认路由探测（如 `8.8.8.8:80`）才能拿到真实网卡地址。
pub fn detect_outbound_ipv4_any(probes: &[&str]) -> Option<IpAddr> {
    probes.iter().find_map(|probe| detect_outbound_ipv4(probe))
}

/// 解析对外通告的主机地址。
///
/// 优先级：
/// 1. `override_host`（环境变量显式指定，适配 NAT / 端口映射 / 多网卡）
/// 2. `bind_host` 本身可对外（非回环、非未指定）
/// 3. 按序探测 `probes` 得到的本机对外 IPv4
/// 4. 回退 `bind_host`（探测失败时保持原行为，不阻断启动）
pub fn advertised_host(bind_host: &str, override_host: Option<&str>, probes: &[&str]) -> String {
    if let Some(host) = override_host.map(str::trim).filter(|h| !h.is_empty()) {
        return host.to_string();
    }
    if !is_local_only(bind_host) {
        return bind_host.to_string();
    }
    detect_outbound_ipv4_any(probes)
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| bind_host.to_string())
}

#[cfg(test)]
#[path = "net_tests.rs"]
mod tests;
