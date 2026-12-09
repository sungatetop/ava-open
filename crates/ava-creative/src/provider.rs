//! 创作 Provider 抽象：提交任务、查询状态。

use async_trait::async_trait;

use crate::types::{CreativeParams, CreativeTask, CreativeTaskType};

/// 创作供应商的统一抽象。
///
/// 实现方负责将 `CreativeTaskType + CreativeParams` 翻译为对应第三方 API 的请求，
/// 提交后返回任务 id（或同步完成的资源 URL / data URI），并提供状态查询。
///
/// 模型同步/管理由模型引擎（`ava-providers` 的 `create_model_source`）统一负责，
/// 不再在创作 Provider 侧保留模型同步逻辑。
#[async_trait]
pub trait CreativeProvider: Send + Sync {
    /// 供应商唯一 id（对应配置中的 id）。
    fn id(&self) -> &str;

    /// 供应商类型名（aliyun / openai / minimax）。
    fn name(&self) -> &'static str;

    /// 提交一个创作任务，返回任务 id。
    /// 若返回以 `http` 或 `data:` 开头，视为同步完成的资源（直接可用）。
    async fn submit_task(
        &self,
        task_type: CreativeTaskType,
        params: CreativeParams,
    ) -> Result<String, String>;

    /// 查询任务状态。
    async fn check_status(&self, task_id: &str) -> Result<CreativeTask, String>;

    /// 下载结果文件时是否允许访问内网/环回地址。
    ///
    /// 默认 `false`（云厂商结果走公网 CDN）。
    fn allows_private_download(&self) -> bool {
        false
    }
}

