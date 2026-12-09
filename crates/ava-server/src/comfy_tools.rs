//! ComfyUI Agent 工具：列表 + 详情 + 执行三工具形态（设计文档 §6.2 + 目录拆分优化）。
//!
//! - `comfy_list_workflows`：无参数，返回**已启用**工作流的摘要（模态、媒体槽位名、
//!   prompt/seed/尺寸等能力位、参数计数），不含参数明细——避免启用清单与枚举值域
//!   增长时列表结果膨胀（实测 4 个工作流全量 ≈ 6.8 KB，摘要 ≈ 0.6 KB）；
//! - `comfy_get_workflow`：按名返回单个工作流的完整参数目录（默认值/枚举值域/
//!   数值范围），供构造非默认入参时按需单查；
//! - `comfy_run_workflow`：入参为 RunRequest 产品面投影（`images`/`params` 均为
//!   带名条目数组，不做 map 平铺）；`overrides` 寻址能力仅服务端保留，工具面剔除。
//!   枚举校验失败时报错回传完整值域，模型可自纠，详情单查仅在需要预知值域时使用。
//!
//! 注册条件：`comfy.enabled=true` 且启用清单非空（装配侧 `collect_comfy_tools`
//! 过滤）；P3a 起主面与子代理面均放行（免审批，设计 §6.3 P3 决策）。

use std::sync::Arc;

use base64::Engine as _;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_comfy::ProgressFn;
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolPartial, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};
use ava_toolkit::view_image::{read_image_capped, MAX_VIEW_IMAGE_BYTES};

use crate::comfy_service::ComfyService;

/// 结果归一：`content` = `Value::to_string()`（模型面），`details` = 结构化 value（UI/日志面）。
fn native_result(value: Value) -> AgentToolResult {
    AgentToolResult {
        content: vec![ContentBlock::Text {
            text: value.to_string(),
        }],
        details: value,
        terminate: false,
        added_tool_names: Vec::new(),
    }
}

/// 结果归一（附图版）：文本 JSON 之外以 [`ContentBlock::Image`]（data URL）承载图片
/// 产物，视觉模型经 convert_to_llm 直接看图（对齐 ViewImageTool 机制，设计 §8 P2）。
fn native_result_with_images(value: Value, images: Vec<String>) -> AgentToolResult {
    let mut result = native_result(value);
    result.content.extend(
        images
            .into_iter()
            .map(|image_url| ContentBlock::Image { image_url }),
    );
    result
}

/// 构造 ComfyUI 双工具（装配时在 `enabled` 且启用清单非空才调用）。
///
/// `vision`：当前会话模型是否具备视觉能力（装配点取 `resolved.vision`，对齐
/// ViewImageTool 门控）——仅视觉模型回传图片块，纯文本模型只拿路径文本。
pub fn comfy_tools(service: &ComfyService, vision: bool) -> Vec<Arc<dyn AgentTool>> {
    vec![
        Arc::new(ComfyListTool {
            service: service.clone(),
        }),
        Arc::new(ComfyGetTool {
            service: service.clone(),
        }),
        Arc::new(ComfyRunTool {
            service: service.clone(),
            vision,
        }),
    ]
}

/// 工具 1：列出已启用工作流摘要。
struct ComfyListTool {
    service: ComfyService,
}

impl AgentTool for ComfyListTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "comfy_list_workflows".into(),
            description: Some(
                "列出当前已启用的 ComfyUI 工作流摘要（模态、媒体槽位、prompt/seed/尺寸能力、参数计数）。\
                 先用本工具了解有哪些工作流；需要某工作流的参数明细（默认值/枚举值域/数值范围）时\
                 再用 comfy_get_workflow 按名单查。"
                    .into(),
            ),
            input_schema: json!({"type": "object", "properties": {}}),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("comfy")
    }

    fn execute(
        &self,
        _call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let service = self.service.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let workflows = enabled_workflow_summaries(&service)
                .await
                .map_err(ToolFailure::message)?;
            Ok(native_result(json!({ "workflows": workflows })))
        })
    }
}

/// 工具 2：按名查看单个工作流的完整参数目录。
struct ComfyGetTool {
    service: ComfyService,
}

impl AgentTool for ComfyGetTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "comfy_get_workflow".into(),
            description: Some(
                "查看单个已启用 ComfyUI 工作流的完整参数目录（各参数的名称/类型/默认值/枚举值域/数值范围）。\
                 先用 comfy_list_workflows 浏览工作流摘要；构造非默认参数（枚举取值、边界数值）前\
                 用本工具确认值域。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "workflow": {"type": "string", "description": "工作流名（comfy_list_workflows 返回的 name）"}
                },
                "required": ["workflow"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("comfy")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let service = self.service.clone();
        let workflow = call
            .arguments
            .get("workflow")
            .and_then(Value::as_str)
            .map(String::from);
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let Some(workflow) = workflow else {
                return Err(ToolFailure::message("workflow is required"));
            };
            if !service.enabled() {
                return Err(ToolFailure::message(
                    "ComfyUI 连接未启用（设置 → ComfyUI 连接）",
                ));
            }
            let detail = service
                .workflow_tool_detail(&workflow)
                .await
                .map_err(|e| ToolFailure::message(e.to_string()))?;
            Ok(native_result(workflow_detail(&detail)))
        })
    }
}

/// 工具 3：执行工作流。
struct ComfyRunTool {
    service: ComfyService,
    /// 当前会话模型具备视觉能力时回传首图图片块（装配点门控，见 `comfy_tools`）。
    vision: bool,
}

impl AgentTool for ComfyRunTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "comfy_run_workflow".into(),
            description: Some(
                "执行一个已启用的 ComfyUI 工作流（图片/视频生成等）。\
                 先用 comfy_list_workflows 查看可用工作流摘要（参数明细用 comfy_get_workflow 单查）；\
                 `images` 为带可选槽位名的条目数组（name 缺省按序填充剩余槽位），\
                 非媒体参数经 `params` 带名传入（类型与值域按目录校验）。\
                 视频生成类工作流耗时可达数分钟。"
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "workflow": {"type": "string", "description": "工作流名（comfy_list_workflows 返回的 name）"},
                    "images": {
                        "type": "array",
                        "description": "图片输入条目数组；name 为槽位名（未知名报错并列出可用名），path 为本地绝对路径",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string", "description": "目标槽位名（可选）"},
                                "path": {"type": "string", "description": "图片本地路径"}
                            },
                            "required": ["path"]
                        }
                    },
                    "video": {"type": "string", "description": "输入视频本地路径（仅视频输入工作流）"},
                    "audio": {"type": "string", "description": "输入音频本地路径（仅音频输入工作流）"},
                    "prompt": {"type": "string", "description": "提示词（仅识别到 prompt 注入点的工作流）"},
                    "seed": {"type": "integer", "description": "采样种子（非负整数）"},
                    "params": {
                        "type": "array",
                        "description": "具名参数覆盖（名称+类型按参数目录校验）",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": {"type": "string", "description": "参数名（参数目录中的 name）"},
                                "value": {"description": "覆盖值（类型按目录分类校验）"}
                            },
                            "required": ["name", "value"]
                        }
                    },
                    "width": {"type": "integer", "description": "latent 宽度（与 height 同时提供）"},
                    "height": {"type": "integer", "description": "latent 高度（与 width 同时提供）"}
                },
                "required": ["workflow"]
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        ToolMetadata::low("comfy")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let service = self.service.clone();
        let arguments = call.arguments.clone();
        let cancel = cancel.clone();
        let vision = self.vision;
        // 进度桥：ava-comfy 的文本回调 → ToolPartial 流（心跳 + 阶段消息）。
        let on_progress: ProgressFn = {
            let update = update.clone();
            Arc::new(move |text: &str| {
                update(ToolPartial {
                    text: text.to_string(),
                })
            })
        };
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            let Some(workflow) = arguments.get("workflow").and_then(Value::as_str) else {
                return Err(ToolFailure::message("workflow is required"));
            };
            if !service.enabled() {
                return Err(ToolFailure::message(
                    "ComfyUI 连接未启用（设置 → ComfyUI 连接）",
                ));
            }
            // overrides 寻址能力仅服务端保留，Agent 面剔除。
            let mut body = arguments.clone();
            if let Value::Object(ref mut map) = body {
                map.remove("overrides");
            }
            // 长任务：取消令牌命中时放弃等待（实例侧任务可用 /interrupt 收尾）。
            let run = service.run_with_progress(workflow, &body, Some(on_progress));
            let result = tokio::select! {
                result = run => result,
                _ = cancel.cancelled() => {
                    return Ok(native_result(json!({ "cancelled": true, "workflow": workflow })));
                }
            };
            result
                .map(|value| {
                    if vision {
                        match first_image_data_url(&value) {
                            Some(data_url) => native_result_with_images(value, vec![data_url]),
                            None => native_result(value),
                        }
                    } else {
                        native_result(value)
                    }
                })
                .map_err(|e| ToolFailure::message(e.to_string()))
        })
    }
}

/// 从 run 结果提取首张图片产物的 data URL（`data:{mime};base64,…`）。
///
/// 仅取第一张（多图场景路径仍在文本 JSON 中，模型可用 ViewImage 补看）；
/// 读取失败（缺失/超限/非图片字节）降级 `None` 不使工具失败——产物已在本地归档。
fn first_image_data_url(run_result: &Value) -> Option<String> {
    let outputs = run_result.get("outputs")?.as_array()?;
    let output = outputs
        .iter()
        .find(|o| o.get("kind").and_then(Value::as_str) == Some("image"))?;
    let path = output.get("path")?.as_str()?;
    let (mime, bytes) = match read_image_capped(std::path::Path::new(path), MAX_VIEW_IMAGE_BYTES) {
        Ok(ok) => ok,
        Err(e) => {
            tracing::warn!(path, error = %e, "comfy 图片产物读取失败，结果降级为纯文本");
            return None;
        }
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

/// 工作流摘要投影（列表面）：能力布尔位 + 媒体槽位名 + 标量参数计数，
/// 不含参数明细（options/min/max/default 由 comfy_get_workflow 按需单查）。
fn workflow_summary(w: &Value) -> Value {
    let params = w["params"].as_array().cloned().unwrap_or_default();
    let media_slots: Vec<String> = params
        .iter()
        .filter(|p| p["kind"].as_str() == Some("image"))
        .filter_map(|p| p["name"].as_str().map(String::from))
        .collect();
    let param_count = params
        .iter()
        .filter(|p| {
            !matches!(
                p["kind"].as_str(),
                Some("image") | Some("video") | Some("audio")
            )
        })
        .count();
    json!({
        "name": w["name"],
        "modality": w["modality"],
        "media_slots": media_slots,
        "has_prompt": w["has_prompt"],
        "has_seed": w["has_seed"],
        "has_size": w["has_size"],
        "has_video_input": w["has_video_input"],
        "has_audio_input": w["has_audio_input"],
        "param_count": param_count,
    })
}

/// 工作流详情投影（单查面）：摘要字段 + 完整标量参数目录
/// （name/kind/default/options/min/max，内部寻址字段 node_id/field 不外露）。
fn workflow_detail(w: &Value) -> Value {
    let mut view = workflow_summary(w);
    let params: Vec<Value> = w["params"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|p| {
            !matches!(
                p["kind"].as_str(),
                Some("image") | Some("video") | Some("audio")
            )
        })
        .map(|p| {
            json!({
                "name": p["name"],
                "kind": p["kind"],
                "default": p["default"],
                "options": p["options"],
                "min": p["min"],
                "max": p["max"],
            })
        })
        .collect();
    view["params"] = params.into();
    view
}

/// 已启用工作流的摘要列表（列表面，见 [`workflow_summary`]）。
async fn enabled_workflow_summaries(service: &ComfyService) -> Result<Vec<Value>, String> {
    if !service.enabled() {
        return Err("ComfyUI 连接未启用（设置 → ComfyUI 连接）".into());
    }
    let listing = service.list_workflows().await.map_err(|e| e.to_string())?;
    let summaries = listing["workflows"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|w| w["enabled_as_tool"].as_bool() == Some(true))
        .map(workflow_summary)
        .collect();
    Ok(summaries)
}

#[cfg(test)]
#[path = "comfy_tools_tests.rs"]
mod tests;
