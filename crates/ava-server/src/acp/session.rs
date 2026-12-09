//! ACP 会话 —— 复用 server 会话 run 宿主（`SessionRunHandle`）+ `ava-transcript`
//! 持久化（M10d-3 起）。
//!
//! 每个 ACP `session/new` 对应一个 `AcpSession`，内部持有一个经
//! `SessionService::build_acp_handle` 装配并激活的 run 句柄（工具面/提示词/
//! 压缩/子代理在 `start_run` 装配期产出），从而支持多会话隔离与跨轮消息累积。
//!
//! 生命周期方法：
//! - `create`：`session/new` 新建会话
//! - `load`：`session/load` 按 id 加载既有会话
//! - `resume`：`session/resume` 恢复既有会话
//! - `close`：`session/close` 关闭会话（取消进行中的工作并释放资源）
//! - `cancel`：`session/cancel` 取消当前 prompt 回合

use std::path::PathBuf;
use std::sync::Arc;

use ava_harness::transcript::SessionStore;

use crate::acp::permissions::DelegatingApprover;
use crate::acp::transport::AcpContext;

/// ACP 会话：封装一个已激活的会话 run（句柄注册进 `SessionRunHost`，事件经
/// `SessionService::subscribe` 消费，中断经 `SessionService::interrupt`）。
pub struct AcpSession {
    /// 会话 id。
    pub session_id: String,
    /// 会话工作目录。
    pub cwd: PathBuf,
    /// 审批委托器（注入 prompt 连接以转发 `requestPermission`）。
    pub approver: Arc<DelegatingApprover>,
    /// 运行时模型覆盖（`session/set_config_option` 写入，prompt 时并入
    /// `RunInput.model`；`None` 用会话默认模型）。
    pub model: std::sync::Mutex<Option<String>>,
    /// 取消信号（`session/cancel` 置位，prompt 任务据此中断 run）。
    pub cancel_tx: tokio::sync::watch::Sender<bool>,
}

impl AcpSession {
    /// 新建一个 ACP 会话（`session/new`）。
    pub async fn create(ctx: &AcpContext, cwd: PathBuf) -> Result<Self, String> {
        Self::build(ctx, cwd, None).await
    }

    /// 加载既有会话（`session/load`，不 fork）。
    pub async fn load(ctx: &AcpContext, cwd: PathBuf, session_id: &str) -> Result<Self, String> {
        Self::build(ctx, cwd, Some(session_id)).await
    }

    /// 恢复既有会话（`session/resume`，不 fork）。
    pub async fn resume(ctx: &AcpContext, cwd: PathBuf, session_id: &str) -> Result<Self, String> {
        Self::build(ctx, cwd, Some(session_id)).await
    }

    /// 通用装配：按给定 cwd 与可选会话 id 构建 run 句柄。
    async fn build(
        ctx: &AcpContext,
        cwd: PathBuf,
        resume_session_id: Option<&str>,
    ) -> Result<Self, String> {
        // ACP 会话归属当前座位分区（未登录回退公共根，P5 座位显式化）。
        let partition = ctx.seat.partition_or_public(&ctx.data_dir);
        let store = SessionStore::in_partition(&partition, &cwd).map_err(|e| e.to_string())?;
        // 新建（None）或恢复指定会话的 transcript。
        let transcript = match resume_session_id {
            Some(id) => store.load(id).map_err(|e| e.to_string())?,
            None => {
                let mut t = store.session(false).map_err(|e| e.to_string())?;
                // 会话落点标记：transcript 文件为首次 append 时懒创建，新建会话
                // 若不先落一条 meta notice（is_meta=true，不进模型上下文），跨进程
                // `session/load` 恢复该会话时会因文件不存在而失败。
                t.append_notice(
                    &ava_harness::transcript::next_uuid(),
                    "created",
                    "ACP 会话创建",
                )
                .map_err(|e| e.to_string())?;
                t
            }
        };
        let session_id = transcript.session_id.clone();

        // 每会话一个审批委托器：句柄在需要审批时经它转发 `requestPermission`。
        let approver = Arc::new(DelegatingApprover::new());
        approver.set_session_id_sync(session_id.clone());

        let handle = ctx
            .session_service
            .build_acp_handle(
                &partition,
                &cwd,
                transcript,
                // 原生 Arc 共享面直通。
                ctx.extra_tools.iter().cloned().collect(),
                approver.clone(),
            )
            .await?;
        drop(handle);

        let (cancel_tx, _) = tokio::sync::watch::channel(false);
        Ok(Self {
            session_id,
            cwd,
            approver,
            model: std::sync::Mutex::new(None),
            cancel_tx,
        })
    }

    /// 订阅取消信号（prompt 任务在循环中监听）。
    pub fn cancel_rx(&self) -> tokio::sync::watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }

    /// 请求取消当前 prompt 回合（`session/cancel`）。
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }
}
