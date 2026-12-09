//! 错误类型：按连接期 / 提交期 / 执行期 / 数据期一次建模（设计文档 §5）。
//!
//! 连接期错误自 reqwest 错误源分类（[`ConnectFailure`]）并附带请求 URL 与
//! 可操作指引（指向 设置 → ComfyUI 连接 入口），HTTP 端点与 Agent 工具面
//! 共用同一展示文案（工具面直接 `to_string` 透传）。

/// ComfyUI 集成统一错误。
#[derive(Debug, thiserror::Error)]
pub enum ComfyError {
    /// 连接期失败（自 reqwest 错误分类：拒绝/超时/DNS/其他，附请求 URL）。
    #[error("ComfyUI 连接失败（{kind}）：{url}\n请检查 设置 → ComfyUI 连接 的地址配置，或确认实例已启动。")]
    Connection {
        /// 失败类别（文案中的定位标签）。
        kind: ConnectFailure,
        /// 请求 URL。
        url: String,
    },

    /// 实例鉴权失败（HTTP 401，token 缺失或无效）。
    #[error("ComfyUI 实例鉴权失败（HTTP 401）：{url}\n请检查 设置 → ComfyUI 连接 中 API Token 是否正确。")]
    Unauthorized {
        /// 请求 URL。
        url: String,
    },

    /// 提交期被实例校验拒绝（HTTP 400 + node_errors，参数层错误，可直接反馈用户）。
    #[error("comfy 拒绝工作流提交（HTTP 400）: {details}")]
    SubmitRejected { details: String },

    /// 实例返回非 400/401 的错误状态（如 UI 格式直提的 500）。
    #[error("comfy 实例错误（HTTP {status}）: {body}")]
    Server { status: u16, body: String },

    /// 执行期失败：`/history` 终态 `status_str=error`，含节点定位与原因。
    #[error("comfy 工作流执行失败（节点 {node_type}）: {message}")]
    Execution { node_type: String, message: String },

    /// 轮询超时；任务可能仍在实例上执行（可用 `/interrupt` 取消）。
    #[error("comfy 执行轮询超时（{secs}s），prompt_id={prompt_id}")]
    Timeout { prompt_id: String, secs: u64 },

    /// 工作流数据不合法（格式、形态、命名、寻址等）。
    #[error("工作流不合法: {0}")]
    InvalidWorkflow(String),

    /// 请求参数不合法（请求体形态、参数类型/值域不符；调用方按文案修正后重试）。
    #[error("{0}")]
    InvalidParams(String),

    /// 本地文件 IO。
    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// JSON 解析。
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// 连接期失败类别（自 reqwest 错误源匹配）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectFailure {
    /// 连接被拒（实例未启动 / 端口未监听）。
    Refused,
    /// 主机名解析失败。
    Dns,
    /// 连接或响应超时。
    Timeout,
    /// 其他连接期失败（TLS 握手、连接重置等）。
    Other,
}

impl std::fmt::Display for ConnectFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::Refused => "connect refused",
            Self::Dns => "dns",
            Self::Timeout => "timeout",
            Self::Other => "network",
        };
        f.write_str(label)
    }
}

impl ComfyError {
    /// reqwest 传输错误 → 分类连接错误（URL 取自错误附带的请求地址）。
    pub(crate) fn from_transport(error: reqwest::Error) -> Self {
        let url = error.url().map(ToString::to_string).unwrap_or_default();
        Self::Connection { kind: ConnectFailure::from_reqwest(&error), url }
    }
}

impl ConnectFailure {
    /// 自 reqwest 错误分类：超时优先，其余连接期错误沿错误链下钻 io 源。
    fn from_reqwest(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            return Self::Timeout;
        }
        if !error.is_connect() {
            return Self::Other;
        }
        Self::classify_source(std::error::Error::source(error))
    }

    /// 沿错误链下钻首个 io 错误并分类（refused / dns / 其他；无 io 源归 Other）。
    fn classify_source(mut source: Option<&(dyn std::error::Error + 'static)>) -> Self {
        while let Some(error) = source {
            if let Some(io) = error.downcast_ref::<std::io::Error>() {
                return if io.kind() == std::io::ErrorKind::ConnectionRefused {
                    Self::Refused
                } else if io.to_string().contains("failed to lookup address information") {
                    Self::Dns
                } else {
                    Self::Other
                };
            }
            source = error.source();
        }
        Self::Other
    }
}

#[cfg(test)]
#[path = "error_tests.rs"]
mod tests;
