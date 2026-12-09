//! 配置透传家族处理器（对齐 Dify Start/End/直接回复等"无外部调用"节点）：
//! 从节点 config 读取常量直通输出，无 I/O。

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

use crate::orchestration::model::{
    AggregatorNodeConfig, AssignNodeConfig, EndNodeConfig, StartNodeConfig, StartVarType,
};

use super::{NodeContext, NodeHandler};

/// Start 节点：合并 config 变量声明与运行入参（`start_inputs`），输出
/// `content` / 各变量值与系统级图像清单 `__images`（对齐 Dify Start 变量
/// 模型 + `sys.files` 语义），激活 content 端口出边。
pub(crate) struct StartHandler;

impl NodeHandler for StartHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config = ctx.config().await?;
            let inputs = ctx.start_inputs();
            start_output(config.as_ref(), &inputs)
        })
    }
}

/// Start 输出构造（纯函数便于单测）。
///
/// - 无 `variables`：走 `content` 单文本语义（inputs.content 覆盖 >
///   config.content > 默认开场白）；
/// - 有 `variables`：text 变量校验缺失/类型，image 变量校验路径存在性与
///   扩展名（推断 MIME），required 缺失即失败（走 route_node_error）；
/// - `__images` 为系统级图像清单 `[{name, path, r#type}]`（字段同聊天
///   `AttachmentInput`，供 Agent/Llm 节点系统级收集注入多模态输入），
///   不进入端口语义，非空才写入。
fn start_output(config: Option<&Value>, inputs: &Value) -> Result<Value, String> {
    let parsed: StartNodeConfig = match config {
        Some(v) => serde_json::from_value(v.clone()).unwrap_or_default(),
        None => StartNodeConfig::default(),
    };
    let inputs = inputs.as_object().cloned().unwrap_or_default();

    let mut out = serde_json::Map::new();
    let mut images: Vec<Value> = Vec::new();
    let mut first_text: Option<String> = None;

    if let Some(vars) = &parsed.variables {
        for var in vars {
            let raw = inputs.get(&var.name);
            match var.var_type {
                StartVarType::Text => {
                    let value = match raw {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Null) | None => {
                            if var.required {
                                return Err(format!("Start 输入变量 {} 缺失（必填）", var.name));
                            }
                            String::new()
                        }
                        Some(_) => {
                            return Err(format!(
                                "Start 输入变量 {} 类型不符（应为字符串）",
                                var.name
                            ));
                        }
                    };
                    if first_text.is_none() && !value.is_empty() {
                        first_text = Some(value.clone());
                    }
                    out.insert(var.name.clone(), Value::String(value));
                }
                StartVarType::Image => {
                    let paths: Vec<String> = match raw {
                        Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
                        Some(Value::Array(items)) => items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect(),
                        Some(Value::Null) | None => Vec::new(),
                        Some(_) => {
                            return Err(format!(
                                "Start 输入变量 {} 类型不符（应为路径或路径数组）",
                                var.name
                            ));
                        }
                    };
                    if paths.is_empty() && var.required {
                        return Err(format!("Start 输入变量 {} 缺失（必填）", var.name));
                    }
                    for path in &paths {
                        if !std::path::Path::new(path).exists() {
                            return Err(format!("Start 输入图像 {} 不存在: {path}", var.name));
                        }
                        let Some(mime) = image_mime(path) else {
                            return Err(format!(
                                "Start 输入图像 {} 不是支持的图像类型: {path}",
                                var.name
                            ));
                        };
                        let name = std::path::Path::new(path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| var.name.clone());
                        images
                            .push(serde_json::json!({ "name": name, "path": path, "type": mime }));
                    }
                    out.insert(
                        var.name.clone(),
                        Value::Array(paths.into_iter().map(Value::String).collect()),
                    );
                }
            }
        }
    }

    // content 端口：显式 inputs.content > config.content > 首个非空文本变量 > 默认开场白。
    let content = inputs
        .get("content")
        .and_then(Value::as_str)
        .map(String::from)
        .or(parsed.content)
        .or(first_text)
        .unwrap_or_else(|| "Flow started".to_string());
    out.insert("content".to_string(), Value::String(content));
    if !images.is_empty() {
        out.insert("__images".to_string(), Value::Array(images));
    }
    out.insert(
        "__matched_port".to_string(),
        Value::String("content".to_string()),
    );
    Ok(Value::Object(out))
}

/// 按扩展名推断图像 MIME（仅 Start image 变量白名单校验用）。
fn image_mime(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        _ => return None,
    })
}

/// End 节点：流程终点。声明了输出变量（config.outputs）时从变量池收集
/// `{name: value}`（缺失填 Null，不阻断终点），挂 `structured` 键进入 run
/// 结构化输出链（对齐 Dify「workflow outputs = End 节点 outputs」）；未声明
/// 时从入边上游自动派生（见 [`derive_upstream_outputs`]），无任何上游时维持
/// 纯终点语义。
pub(crate) struct EndHandler;

impl NodeHandler for EndHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config = ctx.config().await?;
            let pool = ctx.pool().await;
            Ok(end_output(config.as_ref(), &pool, &input))
        })
    }
}

/// End 输出构造（纯函数便于单测）。
///
/// - 无声明：从入边上游自动派生 `structured`（接收了上游输出即输出它）；
///   无可用上游时维持 `Flow ended` 原终点语义；
/// - 有声明：返回 `{"output": 入参透传, "structured": {name: value}}`，
///   `value_selector` 沿 `[node_id, var, ...attr]` 从变量池链式下钻，未命中
///   填 Null（终点不因缺值失败）。
fn end_output(config: Option<&Value>, pool: &HashMap<String, Value>, input: &Value) -> Value {
    let parsed: EndNodeConfig = match config {
        Some(v) => serde_json::from_value(v.clone()).unwrap_or_default(),
        None => EndNodeConfig::default(),
    };
    let decls = parsed.outputs.unwrap_or_default();
    let structured = if decls.is_empty() {
        match derive_upstream_outputs(pool, input) {
            Value::Null => return Value::String("Flow ended".to_string()),
            derived => derived,
        }
    } else {
        let mut structured = serde_json::Map::new();
        for d in decls {
            let value =
                super::super::template::resolve_graph_value(pool, &d.value_selector.join("."))
                    .unwrap_or(Value::Null);
            structured.insert(d.name, value);
        }
        Value::Object(structured)
    };
    serde_json::json!({
        "output": input,
        "structured": structured,
    })
}

/// 未声明输出时从入边派生 End 结构化输出（纯函数便于单测）。
///
/// 上游集合取 `input.__meta.nodes` 键（每源节点唯一；`inputs` 按 target_port
/// 键控，多边共端口会互相覆盖，不可作键源），取值经变量池（全量节点输出）：
/// - 恰一个上游且其输出为对象 → 直接透传该对象（最常见的 agent→end 形态，
///   调用方拿到 `{text, usage, ...}` 即可消费）；
/// - 其余（多上游 / 非对象输出）→ `{source_id: output}` 键控对象（键稳定唯一）；
/// - 无可用上游（未连线或输出未落池）→ Null（外层据此维持 Flow ended）。
fn derive_upstream_outputs(pool: &HashMap<String, Value>, input: &Value) -> Value {
    let sources = input
        .get("__meta")
        .and_then(|m| m.get("nodes"))
        .and_then(Value::as_object)
        .map(|nodes| nodes.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut outputs = serde_json::Map::new();
    for id in sources {
        if let Some(value) = pool.get(&id) {
            outputs.insert(id, value.clone());
        }
    }
    if outputs.len() == 1 {
        let single = outputs.values().next().cloned().unwrap_or(Value::Null);
        if single.is_object() {
            return single;
        }
    }
    if outputs.is_empty() {
        return Value::Null;
    }
    Value::Object(outputs)
}

/// 文本输入节点：上游输入直通输出（预览/透传用）；无上游输入时回退
/// config.content（invoke 自动入参经此注入预览文本）。
pub(crate) struct PassthroughHandler;

impl NodeHandler for PassthroughHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config = ctx.config().await?;
            Ok(passthrough_output(input, config.as_ref()))
        })
    }
}

/// 透传输出（纯函数便于单测）：有上游输入（`inputs` 非空对象）直通保持既有
/// 语义；无上游时 config.content 存在则输出它（覆盖式注入语义），否则原样透传。
fn passthrough_output(input: Value, config: Option<&Value>) -> Value {
    let has_upstream = input
        .get("inputs")
        .and_then(Value::as_object)
        .is_some_and(|m| !m.is_empty());
    if has_upstream {
        return input;
    }
    config
        .and_then(|c| c.get("content"))
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(input)
}

/// 校验自动提取 image 变量的取值（invoke 注入前 fail fast；对齐 Start
/// image 变量规则：字符串或字符串数组，路径须存在且扩展名在 MIME 白名单内）。
pub(crate) fn validate_image_value(var_name: &str, value: &Value) -> Result<(), String> {
    let paths: Vec<&str> = match value {
        Value::String(s) if s.is_empty() => Vec::new(),
        Value::String(s) => vec![s.as_str()],
        Value::Array(items) => {
            if let Some(bad) = items.iter().position(|v| !v.is_string()) {
                return Err(format!(
                    "入参 {var_name} 类型不符（应为路径或路径数组，第 {} 项非字符串）",
                    bad + 1
                ));
            }
            items.iter().filter_map(Value::as_str).collect()
        }
        _ => return Err(format!("入参 {var_name} 类型不符（应为路径或路径数组）")),
    };
    for path in paths {
        if !std::path::Path::new(path).exists() {
            return Err(format!("入参图像 {var_name} 不存在: {path}"));
        }
        if image_mime(path).is_none() {
            return Err(format!("入参图像 {var_name} 不是支持的图像类型: {path}"));
        }
    }
    Ok(())
}

/// 文本赋值节点：输出 config.content 常量。
pub(crate) struct TextAssignHandler;

impl NodeHandler for TextAssignHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let content = ctx
                .config()
                .await?
                .and_then(|c| c.get("content").cloned())
                .unwrap_or(Value::Null);
            Ok(serde_json::json!({ "content": content, "__matched_port": "content" }))
        })
    }
}

/// 知识库节点：输出 config.kb_id。
pub(crate) struct KnowledgeBaseHandler;

impl NodeHandler for KnowledgeBaseHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let kb_id = ctx
                .config()
                .await?
                .and_then(|c| c.get("kb_id").cloned())
                .unwrap_or(Value::Null);
            Ok(serde_json::json!({ "kb_id": kb_id, "__matched_port": "kb_id" }))
        })
    }
}

/// 变量赋值节点（对齐 Dify variable-assigner 的直线简化）：value 常量直通 /
/// `{{#node.var#}}` 模板引用渲染；声明 `write_to` 时把键值写回会话变量
/// （conversation 命名空间虚拟节点，run 收尾同步到会话 JSON 跨 run 存续）。
pub(crate) struct AssignHandler;

impl NodeHandler for AssignHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config = ctx.config().await?;
            let pool = ctx.pool().await;
            let value = assign_value(config.as_ref(), &pool);
            let write_to = config
                .as_ref()
                .and_then(|c| serde_json::from_value::<AssignNodeConfig>(c.clone()).ok())
                .and_then(|c| c.write_to);
            if let Some(name) = write_to {
                ctx.executor
                    .write_conversation_var(name, value.clone())
                    .await;
            }
            Ok(serde_json::json!({ "value": value, "__matched_port": "value" }))
        })
    }
}

/// assign 取值（纯函数便于单测）：字符串含 `{{#...#}}` 引用时按变量池渲染，
/// 其余类型常量直通；缺省 Null。
fn assign_value(config: Option<&Value>, pool: &HashMap<String, Value>) -> Value {
    config
        .and_then(|c| serde_json::from_value::<AssignNodeConfig>(c.clone()).ok())
        .and_then(|c| c.value)
        .map(|v| match &v {
            Value::String(s) if super::super::template::has_graph_refs(s) => {
                Value::String(super::super::template::render_graph_template(s, pool))
            }
            other => other.clone(),
        })
        .unwrap_or(Value::Null)
}

/// 文件/图片节点：输出 config.file_path（File 与 Image 共用）。
pub(crate) struct FileHandler;
impl NodeHandler for FileHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let path = ctx
                .config()
                .await?
                .and_then(|c| {
                    c.get("file_path")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                })
                .unwrap_or_default();
            Ok(serde_json::json!({ "output": path, "__matched_port": "output" }))
        })
    }
}

/// 变量聚合节点（对齐 Dify VARIABLE_AGGREGATOR）：按 config.sources 顺序
/// 从变量池取首个非 Null 值，输出到固定 `output` 端口；无命中输出 Null。
/// 多分支汇入时只有命中分支的节点在变量池中有输出，天然「取命中分支」。
pub(crate) struct AggregatorHandler;

impl NodeHandler for AggregatorHandler {
    fn run<'a>(
        &'a self,
        ctx: NodeContext<'a>,
        _input: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'a>> {
        Box::pin(async move {
            let config = ctx.config().await?;
            let pool = ctx.pool().await;
            Ok(aggregator_output(config.as_ref(), &pool))
        })
    }
}

/// 聚合器输出（纯函数便于单测）：按 sources 顺序取首个非 Null 值。
fn aggregator_output(config: Option<&Value>, pool: &HashMap<String, Value>) -> Value {
    let parsed: AggregatorNodeConfig = match config {
        Some(v) => serde_json::from_value(v.clone()).unwrap_or_default(),
        None => AggregatorNodeConfig::default(),
    };
    for selector in &parsed.sources {
        if let Some(value) = super::super::template::resolve_graph_value(pool, &selector.join("."))
        {
            if !value.is_null() {
                return serde_json::json!({ "output": value, "__matched_port": "output" });
            }
        }
    }
    serde_json::json!({ "output": Value::Null, "__matched_port": "output" })
}

#[cfg(test)]
#[path = "sources_tests.rs"]
mod tests;
