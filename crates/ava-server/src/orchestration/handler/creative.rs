//! 创作生成家族处理器（12 节点共用一个 [`CreativeGenHandler`]）。
//!
//! NodeType 与 `ava_creative::CreativeTaskType` 同名映射（model.rs
//! [`super::super::model::creative_task_of`]），执行 = 组装
//! [`CreativeParams`] → `CreativeManager` 提交 → 取消感知轮询 → 按产物
//! 类型输出（图/视/音/文四类键名）。text_process 不走生成供应商，复用
//! 编排 LLM 通道（`run_llm_turn`，带流式回灌/节点缓存/取消）。
//!
//! 输入取值通道（对齐设计文档 §5.3）：连线值（家族解包）> config（模板
//! 渲染）；prompt/text 端口模板优先，连线兜底。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

use ava_creative::{CreativeManager, CreativeParams, CreativeStatus, CreativeTaskType};

use super::agent::{base_request, run_llm_turn};
use super::{NodeContext, NodeHandler};
use crate::orchestration::model::{CreativeNodeConfig, NodeLlmRequest};
use crate::orchestration::template::render_graph_template;

/// 创作生成家族处理器（工厂按 `creative_task_of` 映射注入任务类型）。
pub(crate) struct CreativeGenHandler {
    task_type: CreativeTaskType,
}

impl CreativeGenHandler {
    pub(crate) fn new(task_type: CreativeTaskType) -> Self {
        Self { task_type }
    }

    /// 生成类任务执行（非 text_process）。
    async fn run_generation(
        &self,
        ctx: &NodeContext<'_>,
        config: &CreativeNodeConfig,
        input_data: &Value,
    ) -> Result<Value, String> {
        let pool = ctx.pool().await;
        // 提示词（模板优先，连线兜底）；语音克隆/语音识别无提示词端口。
        let prompt = if matches!(
            self.task_type,
            CreativeTaskType::VoiceClone | CreativeTaskType::SpeechToText
        ) {
            String::new()
        } else {
            render_or_connected(config.prompt.as_deref(), input_data, "prompt", &pool).ok_or_else(
                || {
                    format!(
                        "{}节点缺少提示词：请连线提供 prompt 端口或在节点表单填写",
                        self.task_type.label()
                    )
                },
            )?
        };

        // 文件类输入（按任务类型映射端口；required 端口缺失 → 可读错误）。
        let required_path = |port: &str, what: &str| {
            connected_path_value(input_data, port).ok_or_else(|| {
                format!(
                    "{}节点缺少{what}：请从上游连线提供 {port} 端口（本地路径/URL）",
                    self.task_type.label()
                )
            })
        };
        let (image_path, audio_path, video_path) = match self.task_type {
            CreativeTaskType::TextImageToImage
            | CreativeTaskType::ImageEdit
            | CreativeTaskType::TextImageToVideo
            | CreativeTaskType::ReferenceToVideo => {
                (Some(required_path("image_path", "输入图片")?), None, None)
            }
            CreativeTaskType::VideoEdit => {
                (None, None, Some(required_path("video_path", "输入视频")?))
            }
            CreativeTaskType::VoiceClone | CreativeTaskType::SpeechToText => {
                (None, Some(required_path("audio_path", "输入音频")?), None)
            }
            _ => (None, None, None),
        };

        // provider/model 解析：连线 > config > 任务类型默认 > 第一个已配置供应商。
        let manager = ctx.executor.env.creative_manager();
        let task_key = serde_json::to_string(&self.task_type)
            .map(|s| s.trim_matches('"').to_string())
            .unwrap_or_default();
        let default_entry = manager.get_defaults().get(&task_key).cloned();
        let provider = connected_path_value(input_data, "provider")
            .or_else(|| config.provider.clone())
            .or_else(|| default_entry.as_ref().map(|e| e.provider.clone()))
            .or_else(|| manager.list_configs().first().map(|c| c.id.clone()))
            .ok_or("未配置创作供应商：请先在创作设置中添加并启用供应商")?;
        let model = connected_path_value(input_data, "model_id")
            .or_else(|| config.model.clone())
            .or_else(|| default_entry.as_ref().map(|e| e.model.clone()));

        let params = CreativeParams {
            prompt,
            aspect_ratio: config.aspect_ratio.clone(),
            width: config.width,
            height: config.height,
            model,
            duration: config.duration,
            // 音色复用 camera_control 通道（对齐创作工具层 voice 传参）。
            camera_control: config.voice.clone(),
            image_path,
            audio_path,
            video_path,
            operation: config.operation.clone(),
            text: None,
        };

        // 产物落 <编排会话 workspace>/assets/generated（与创作工具会话绑定一致）。
        let workspace = {
            let session = ctx.executor.session.lock().await;
            session.workspace_path.clone()
        };
        let assets_dir = Some(
            std::path::PathBuf::from(workspace)
                .join("assets")
                .join("generated"),
        );
        let task_id = manager
            .submit_task_with_assets_dir(&provider, self.task_type, params, assets_dir)
            .await?;
        let task = wait_creative_task(manager, &task_id, ctx.executor.cancelled.as_ref()).await?;

        if self.task_type == CreativeTaskType::SpeechToText {
            // 供应商以转写文档（URL→本地文件）形式返回结果，text 承载本地
            // 转写文件路径（与创作画布行为一致）。
            let text = task
                .local_path
                .clone()
                .or_else(|| task.result_url.clone())
                .unwrap_or_default();
            return Ok(json!({ "text": text, "__matched_port": "text" }));
        }
        Ok(generation_output(self.task_type, &task))
    }

    /// 文本处理执行（走编排 LLM 通道：流式回灌/节点缓存/取消）。
    async fn run_text_process(
        &self,
        ctx: &NodeContext<'_>,
        config: &CreativeNodeConfig,
        input_data: &Value,
    ) -> Result<Value, String> {
        let pool = ctx.pool().await;
        let text = render_or_connected(config.prompt.as_deref(), input_data, "text", &pool)
            .ok_or("文本处理节点缺少输入文本：请连线提供 text 端口或在节点表单填写")?;
        let model_id =
            connected_path_value(input_data, "model_id").or_else(|| config.model.clone());
        let req = NodeLlmRequest {
            prompt: text,
            system_prompt: Some(text_process_instruction(config.operation.as_deref())),
            model_id,
            // 单轮语义：工具全禁（对齐 LLM 节点）。
            tools: Some(vec![]),
            ..base_request(ctx).await?
        };
        let (text, usage, _) = run_llm_turn(ctx.executor, ctx.node_id, req)
            .await
            .map_err(|e| format!("文本处理执行失败: {e}"))?;
        Ok(json!({
            "text": text,
            "usage": {
                "prompt_tokens": usage.prompt_tokens,
                "completion_tokens": usage.completion_tokens,
                "total_tokens": usage.total_tokens,
            },
            "__matched_port": "text",
        }))
    }
}

impl NodeHandler for CreativeGenHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input_data: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config: CreativeNodeConfig = ctx
                .config()
                .await?
                .map(|v| {
                    serde_json::from_value(v).map_err(|e| format!("Invalid creative config: {e}"))
                })
                .transpose()?
                .unwrap_or_default();

            if self.task_type.is_text() {
                self.run_text_process(&ctx, &config, &input_data).await
            } else {
                self.run_generation(&ctx, &config, &input_data).await
            }
        })
    }
}

// ---------------------------------------------------------------------------
// 纯函数辅助（便于单测）
// ---------------------------------------------------------------------------

/// 连线值家族解包：上游输出对象按键序 `[<port>, "output", "value", "content",
/// "text"]` 取首个非空字符串（覆盖 LLM/Agent/assign/文本/资源节点与生成家族
/// 全部输出形状）；原始字符串直接采用；显式 null / 全空 = 未提供。
pub(crate) fn connected_path_value(input_data: &Value, port: &str) -> Option<String> {
    let v = input_data.get("inputs")?.get(port)?;
    if v.is_null() {
        return None;
    }
    if let Some(s) = v.as_str() {
        return (!s.trim().is_empty()).then(|| s.to_string());
    }
    for key in [port, "output", "value", "content", "text"] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// 文本输入解析：config 模板渲染优先（模板可精确引用多个上游），为空回退
/// 连线值（家族解包）；两者皆空 = `None`。
pub(crate) fn render_or_connected(
    template: Option<&str>,
    input_data: &Value,
    port: &str,
    pool: &HashMap<String, Value>,
) -> Option<String> {
    if let Some(tpl) = template {
        let rendered = render_graph_template(tpl, pool);
        if !rendered.trim().is_empty() {
            return Some(rendered);
        }
    }
    connected_path_value(input_data, port)
}

/// 文本处理操作 → 系统指令（文案对齐 routes/creative.rs 的 text_process
/// 路径；画布渐进移除后二者可合一）。
fn text_process_instruction(operation: Option<&str>) -> String {
    let op_desc = match operation {
        Some("translate") => "翻译为中文",
        Some("rewrite") => "重写",
        Some("expand") => "扩写",
        Some("compress") => "压缩",
        Some("format") => "格式化排版",
        // 缺省 = 摘要。
        _ => "摘要",
    };
    format!("你是专业的文本处理助手。请对用户提供的文本执行「{op_desc}」操作，直接输出处理后的结果，不要添加任何解释或前后缀。")
}

/// 生成任务输出对象（图/视/音三族键名；产物路径缺失时回退供应商原始 URL）。
fn generation_output(task_type: CreativeTaskType, task: &ava_creative::CreativeTask) -> Value {
    let (path_key, url_key) = if task_type.is_image() {
        ("image_path", "image_url")
    } else if task_type.is_video() {
        ("video_path", "video_url")
    } else {
        ("audio_path", "audio_url")
    };
    let mut out = serde_json::Map::new();
    if let Some(path) = task.local_path.as_ref().or(task.result_url.as_ref()) {
        out.insert(path_key.to_string(), json!(path));
    }
    if let Some(url) = task.result_url.as_ref() {
        out.insert(url_key.to_string(), json!(url));
    }
    out.insert("__matched_port".to_string(), json!(path_key));
    Value::Object(out)
}

/// 取消感知的任务等待：3s × 100 轮询（约 5 分钟上限，与创作画布/工具一致）。
///
/// 相对创作工具层的差异：每轮轮询前检查运行取消信号（stop 即时退出，不必等
/// 生成任务跑完）；Completed 后产物下载为 spawn 异步，短暂宽限等待
/// `local_path` 落盘（至多 ~20s），超宽限仍回退 result_url。
async fn wait_creative_task(
    manager: &CreativeManager,
    task_id: &str,
    cancelled: &AtomicBool,
) -> Result<ava_creative::CreativeTask, String> {
    for _ in 0..100 {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Execution cancelled".to_string());
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let task = manager
            .get_task(task_id)
            .ok_or_else(|| format!("task {task_id} not found"))?;
        match task.status {
            CreativeStatus::Completed => {
                if task.local_path.is_some() {
                    return Ok(task);
                }
                // 产物下载在后台进行：宽限轮询等待落盘。
                for _ in 0..7 {
                    if cancelled.load(Ordering::Relaxed) {
                        return Err("Execution cancelled".to_string());
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    if let Some(t) = manager.get_task(task_id) {
                        if t.local_path.is_some() {
                            return Ok(t);
                        }
                    }
                }
                return Ok(manager.get_task(task_id).unwrap_or(task));
            }
            CreativeStatus::Failed { failed } => return Err(format!("生成任务失败: {failed}")),
            _ => {}
        }
    }
    Err(format!("生成任务超时（约 5 分钟）：task {task_id}"))
}

#[cfg(test)]
#[path = "creative_tests.rs"]
mod tests;
