//! ComfyUI 工作流执行节点处理器。
//!
//! 执行 comfy 工作流库中的工作流：取值通道为「连线值优先，config 表单
//! 兜底，prompt 支持模板渲染」（对齐 P3 评估文档拍板）→ 组装 run 请求体 →
//! `ComfyService.run_with_progress`（内部完成提交/轮询/产物归档，心跳经
//! NodeDelta 事件写入节点进度）→ 产物路径输出（`outputs` 数组 + 首个产物
//! 便捷键，对齐创作家族输出形状）。
//! 具名参数按命名形态分流（P4a）：媒体槽位名（image_N/video/audio）走媒体
//! 通道定向注入，其余进 params 标量通道。
//!
//! 取消感知：`select!` 轮询运行取消信号，stop 即时退出（ComfyUI 侧任务
//! 放任，与创作家族「stop 不等供应商任务跑完」语义一致）。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::creative::connected_path_value;
use super::{NodeContext, NodeHandler};
use crate::orchestration::model::ComfyNodeConfig;
use crate::orchestration::template::render_graph_template;

/// ComfyUI 工作流执行节点处理器。
pub(crate) struct ComfyWorkflowHandler;

impl NodeHandler for ComfyWorkflowHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input_data: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config: ComfyNodeConfig = ctx
                .config()
                .await?
                .map(|v| {
                    serde_json::from_value(v).map_err(|e| format!("Invalid comfy config: {e}"))
                })
                .transpose()?
                .unwrap_or_default();

            let service = ctx
                .executor
                .env
                .comfy_service()
                .ok_or("未配置 ComfyUI 连接：请先在设置 → ComfyUI 中完成连接配置")?;
            if !service.enabled() {
                return Err("ComfyUI 连接未启用：请先在设置 → ComfyUI 中启用连接".to_string());
            }

            // 工作流名：连线 > config。
            let workflow = connected_path_value(&input_data, "workflow")
                .or_else(|| config.workflow.clone())
                .ok_or(
                    "Comfy 工作流节点缺少工作流名：请连线提供 workflow 端口或在节点表单选择工作流",
                )?;
            let body = run_body(&config, &input_data, &ctx.pool().await)?;

            let cancelled = ctx.executor.cancelled.as_ref();
            // 进度心跳（P4b）：执行期等待/队列剩余经 NodeDelta WS 事件写入节点卡
            // 流式预览区（运行中实时刷新，完成即随状态切换消失）。
            let on_progress = Arc::new(ctx.executor.progress_emitter(ctx.node_id));
            let result = tokio::select! {
                result = service.run_with_progress(&workflow, &body, Some(on_progress)) => {
                    result.map_err(|e| format!("Comfy 工作流执行失败: {e}"))
                }
                _ = wait_cancelled(cancelled) => Err("Execution cancelled".to_string()),
            }?;
            Ok(comfy_output(&result))
        })
    }
}

// ---------------------------------------------------------------------------
// 纯函数辅助（便于单测）
// ---------------------------------------------------------------------------

/// 组装 comfy run 请求体（与 comfy 工具/HTTP run 端点同一入参形态，复用
/// `run_request_from_json` 的解析校验）：连线值优先，config 表单兜底。
fn run_body(
    config: &ComfyNodeConfig,
    input_data: &Value,
    pool: &HashMap<String, Value>,
) -> Result<Value, String> {
    let mut body = Map::new();
    // prompt：连线值优先，config 模板兜底（{{#node.var#}} 渲染后非空才采用）。
    let prompt = connected_path_value(input_data, "prompt").or_else(|| {
        config
            .prompt
            .as_deref()
            .map(|tpl| render_graph_template(tpl, pool))
            .filter(|rendered| !rendered.trim().is_empty())
    });
    if let Some(prompt) = prompt {
        body.insert("prompt".into(), json!(prompt));
    }
    if let Some(seed) = connected_number(input_data, "seed").or(config.seed) {
        body.insert("seed".into(), json!(seed));
    }
    let width = connected_number(input_data, "width")
        .map(|v| v as u32)
        .or(config.width);
    let height = connected_number(input_data, "height")
        .map(|v| v as u32)
        .or(config.height);
    match (width, height) {
        (Some(w), Some(h)) => {
            body.insert("width".into(), json!(w));
            body.insert("height".into(), json!(h));
        }
        (None, None) => {}
        _ => return Err("Comfy 工作流节点的 width 与 height 须同时提供（连线或表单）".into()),
    }
    // 标准 image 端口：单张无名图（无名条目由运行时按节点 id 序填首个空槽）；
    // 多图/定向注入经下方具名媒体槽位端口（image_2 等）。
    let mut images: Vec<Value> = Vec::new();
    if let Some(raw) = input_data
        .get("inputs")
        .and_then(|inputs| inputs.get("image"))
    {
        if let Some(path) = connected_media_value("image", raw) {
            images.push(json!({ "path": path }));
        }
    }
    // 具名参数：config.params 兜底 + 同名连线端口覆盖（前端按参数目录生成
    // 动态端口，连线值经此注入；未知名由 run_request_from_json 按目录校验）。
    // 媒体形态名（image_N/video/audio）分流到媒体通道：image 定向注入对应
    // 槽位，video/audio 进单媒体字段。
    let mut named = config.params.clone();
    if let Some(inputs) = input_data.get("inputs").and_then(Value::as_object) {
        for (name, raw) in inputs {
            if STANDARD_PORTS.contains(&name.as_str()) {
                continue;
            }
            match media_slot_kind(name) {
                Some(slot) => {
                    if let Some(path) = connected_media_value(name, raw) {
                        match slot {
                            MediaSlot::Image => images.push(json!({ "name": name, "path": path })),
                            MediaSlot::Video => {
                                body.insert("video".into(), json!({ "path": path }));
                            }
                            MediaSlot::Audio => {
                                body.insert("audio".into(), json!({ "path": path }));
                            }
                        }
                    }
                }
                None => {
                    if let Some(val) = connected_param_value(name, raw) {
                        named.insert(name.clone(), val);
                    }
                }
            }
        }
    }
    // config.params 中的媒体同名条目：媒体输入不支持 params/表单配置，提前
    // 报可读错误（避免执行期校验才拒；表单不产生媒体条目，API 直调可能）。
    for name in named.keys() {
        if media_slot_kind(name).is_some() {
            return Err(format!(
                "参数 {name} 是媒体输入，请在画布将媒体源连线到对应媒体端口（不支持 params/表单配置）"
            ));
        }
    }
    if !images.is_empty() {
        body.insert("images".into(), json!(images));
    }
    if !named.is_empty() {
        let entries: Vec<Value> = named
            .iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        body.insert("params".into(), json!(entries));
    }
    Ok(Value::Object(body))
}

/// 具名参数之外的固定注入端口（workflow/标准覆盖通道）。
const STANDARD_PORTS: [&str; 6] = ["workflow", "prompt", "seed", "width", "height", "image"];

/// 媒体槽位形态（按端口命名直配，零目录依赖）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaSlot {
    Image,
    Video,
    Audio,
}

/// 端口名 → 媒体槽位判定：目录媒体槽位命名固定为 `image`/`image_N`（多图
/// 第 N 槽）/`video`/`audio`（catalog 命名规则，全目录唯一），按命名形态
/// 直配媒体通道；其余名走标量 params 通道（执行期校验兜底可读报错）。
fn media_slot_kind(name: &str) -> Option<MediaSlot> {
    match name {
        "image" => Some(MediaSlot::Image),
        "video" => Some(MediaSlot::Video),
        "audio" => Some(MediaSlot::Audio),
        _ => name
            .strip_prefix("image_")
            .filter(|suffix| suffix.parse::<u32>().is_ok())
            .map(|_| MediaSlot::Image),
    }
}

/// 媒体连线值提取（媒体端口）：优先 `__matched_port` 指向键（创作家族/comfy
/// 产物输出 `{image_path, __matched_port}` 形状），回退家族键序
/// `[<port>, "output", "value", "content", "text", "path"]`；原始字符串直取；
/// 要求非空字符串（媒体路径），其余类型 = 未提供。
fn connected_media_value(port: &str, v: &Value) -> Option<String> {
    if v.is_null() {
        return None;
    }
    let take = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    if let Some(s) = v.as_str() {
        return take(s);
    }
    if let Some(matched) = v.get("__matched_port").and_then(Value::as_str) {
        if let Some(path) = v.get(matched).and_then(Value::as_str).and_then(take) {
            return Some(path);
        }
    }
    for key in [port, "output", "value", "content", "text", "path"] {
        if let Some(path) = v.get(key).and_then(Value::as_str).and_then(take) {
            return Some(path);
        }
    }
    None
}

/// 连线参数值提取（具名参数端口）：原始标量直取（bool/int/float/string），
/// 对象按家族键序 `[<port>, "output", "value", "content", "text"]` 取首个
/// 标量；null/空串/无标量 = 未提供。
fn connected_param_value(port: &str, v: &Value) -> Option<Value> {
    if v.is_null() {
        return None;
    }
    let scalar = |x: &Value| -> Option<Value> {
        match x {
            Value::Bool(_) | Value::Number(_) => Some(x.clone()),
            Value::String(s) if !s.trim().is_empty() => Some(json!(s.trim())),
            _ => None,
        }
    };
    if let Some(s) = scalar(v) {
        return Some(s);
    }
    for key in [port, "output", "value", "content", "text"] {
        if let Some(s) = v.get(key).and_then(scalar) {
            return Some(s);
        }
    }
    None
}

/// 连线数值解包（seed/width/height 等 Int 端口）：数字直取，字符串解析；
/// 家族键序解包同 [`connected_path_value`]（对象输出 {output}/{value}/{content}）。
fn connected_number(input_data: &Value, port: &str) -> Option<u64> {
    let v = input_data.get("inputs")?.get(port)?;
    if v.is_null() {
        return None;
    }
    let as_num = |x: &Value| -> Option<u64> {
        x.as_u64()
            .or_else(|| x.as_str().and_then(|s| s.trim().parse().ok()))
    };
    if let Some(n) = as_num(v) {
        return Some(n);
    }
    for key in [port, "output", "value", "content", "text"] {
        if let Some(n) = v.get(key).and_then(as_num) {
            return Some(n);
        }
    }
    None
}

/// comfy run 结果 → 节点输出对象：`outputs` 数组 + `prompt_id` + 首个产物
/// 便捷键（image_path/video_path/audio_path，对齐创作家族输出形状，下游
/// 节点经家族解包可直接消费路径）；无产物时 `__matched_port` 指向 outputs。
fn comfy_output(result: &Value) -> Value {
    let outputs = result
        .get("outputs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("outputs".into(), json!(outputs));
    if let Some(id) = result.get("prompt_id") {
        out.insert("prompt_id".into(), id.clone());
    }
    let matched = outputs.first().and_then(|first| {
        let kind = first.get("kind").and_then(Value::as_str).unwrap_or("image");
        let key = match kind {
            "video" => "video_path",
            "audio" => "audio_path",
            _ => "image_path",
        };
        let path = first.get("path")?;
        out.insert(key.into(), path.clone());
        Some(key)
    });
    out.insert("__matched_port".into(), json!(matched.unwrap_or("outputs")));
    Value::Object(out)
}

/// 取消感知等待：轮询运行取消信号（500ms 粒度足够即时）。
async fn wait_cancelled(cancelled: &AtomicBool) {
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
#[path = "comfy_tests.rs"]
mod tests;
