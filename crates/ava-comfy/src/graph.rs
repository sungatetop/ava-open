//! API 格式 graph 的纯操作：形态校验、标准参数识别、寻址覆盖。
//!
//! 「API 格式」= ComfyUI 前端「导出 (API)」产物：顶层为 `node_id → 节点对象` 映射，
//! 节点含 `class_type` 与 `inputs`（node_id 寻址）；UI 格式（nodes/links 画布）不可执行。

use serde_json::Value;

use crate::error::ComfyError;

/// 字段地址：`{node_id}.{field}`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldAddress {
    /// 节点 id（API 格式顶层键）。
    pub node_id: String,
    /// 节点 `inputs` 内的字段名。
    pub field: String,
}

impl FieldAddress {
    fn new(node_id: &str, field: &str) -> Self {
        Self {
            node_id: node_id.to_string(),
            field: field.to_string(),
        }
    }
}

/// 标准参数识别结果（实验规则，设计文档 §4.1）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StandardParams {
    /// 正向提示词注入点。
    pub prompt: Option<FieldAddress>,
    /// 全部 `LoadImage.image` 输入点（按节点 id 数值序，支持多图）。
    pub images: Vec<FieldAddress>,
    /// `LoadVideo.file` 输入点（视频输入）。
    pub video: Option<FieldAddress>,
    /// `LoadAudio.audio` 输入点（音频输入）。
    pub audio: Option<FieldAddress>,
    /// 采样器种子注入点（`noise_seed` 优先，退化 `seed`）。
    pub seeds: Vec<FieldAddress>,
    /// 标准 latent 尺寸节点 id（`Empty*Latent*` 且含 `width`+`height`；图内标准
    /// latent 源通常唯一，多节点时取节点 id 排序首者）。
    pub size_node: Option<String>,
}

/// 校验 API 格式 graph 形态：顶层对象非空，节点含 `class_type` 字符串，`inputs` 为对象。
pub fn validate_api_graph(graph: &Value) -> Result<(), ComfyError> {
    let Some(nodes) = graph.as_object() else {
        return Err(ComfyError::InvalidWorkflow(
            "顶层必须是 node_id → 节点对象映射（API 格式）；UI 格式请在前端「导出 (API)」".into(),
        ));
    };
    if nodes.is_empty() {
        return Err(ComfyError::InvalidWorkflow(
            "graph 为空（无任何节点）".into(),
        ));
    }
    for (node_id, node) in nodes {
        let class_type = node
            .get("class_type")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ComfyError::InvalidWorkflow(format!("节点 {node_id} 缺少 class_type 字符串"))
            })?;
        if class_type.is_empty() {
            return Err(ComfyError::InvalidWorkflow(format!(
                "节点 {node_id} 的 class_type 为空"
            )));
        }
        if let Some(inputs) = node.get("inputs") {
            if !inputs.is_object() {
                return Err(ComfyError::InvalidWorkflow(format!(
                    "节点 {node_id} 的 inputs 必须是对象"
                )));
            }
        }
    }
    Ok(())
}

/// 标准参数识别（class_type 扫描）：
/// - `prompt`：采样器 `positive` 引用指向的 `CLIPTextEncode.text` 优先；引用不可解析时
///   退化为「唯一 CLIPTextEncode」；仍无命中时回退「被引用节点中唯一的长文本字面量
///   字段」（H3 域节点 `MiniMaxH3ImageToVideo.prompt`、`PrimitiveStringMultiline.value`）；
///   多候选无法消歧则不识别（需寻址覆盖）。
/// - `images`：全部 `LoadImage.image`（按节点 id 数值序，多图按此序注入）。
/// - `video`/`audio`：`LoadVideo.file` / `LoadAudio.audio`（视频/音频输入）。
/// - `size_node`：首个（按节点 id 序）`Empty*Latent*` 且含 `width`+`height` 的节点；
///   `EmptyAceStepLatentAudio` 等无尺寸字段的 latent 节点不识别。
/// - `seeds`：class_type 含 `Sampler` 的节点的 `noise_seed`（退化 `seed`），
///   及 `RandomNoise.noise_seed`。
pub fn standard_params(graph: &Value) -> StandardParams {
    let mut result = StandardParams::default();
    let Some(nodes) = graph.as_object() else {
        return result;
    };

    let mut text_encodes: Vec<&str> = Vec::new();
    let mut size_nodes: Vec<&str> = Vec::new();
    for (node_id, node) in nodes {
        let Some(class_type) = node.get("class_type").and_then(Value::as_str) else {
            continue;
        };
        let inputs = node.get("inputs").and_then(Value::as_object);
        if class_type.starts_with("CLIPTextEncode")
            && inputs.is_some_and(|i| i.contains_key("text"))
        {
            text_encodes.push(node_id);
        }
        if class_type.contains("Sampler") {
            if let Some(inputs) = inputs {
                for field in ["noise_seed", "seed"] {
                    if inputs.contains_key(field) {
                        result.seeds.push(FieldAddress::new(node_id, field));
                        break;
                    }
                }
            }
        }
        // `SamplerCustomAdvanced` 自身无 seed 输入，种子持有于噪声源节点
        // `RandomNoise.noise_seed`（H3/WAN 等子图工作流的标准形态）。
        if class_type == "RandomNoise" && inputs.is_some_and(|i| i.contains_key("noise_seed")) {
            result.seeds.push(FieldAddress::new(node_id, "noise_seed"));
        }
        if class_type == "LoadImage" && inputs.is_some_and(|i| i.contains_key("image")) {
            result.images.push(FieldAddress::new(node_id, "image"));
        }
        if class_type == "LoadVideo" && inputs.is_some_and(|i| i.contains_key("file")) {
            result.video = Some(FieldAddress::new(node_id, "file"));
        }
        if class_type == "LoadAudio" && inputs.is_some_and(|i| i.contains_key("audio")) {
            result.audio = Some(FieldAddress::new(node_id, "audio"));
        }
        // 标准 latent 尺寸源：`Empty*Latent*` 且同时含 width/height。
        if class_type.starts_with("Empty")
            && class_type.contains("Latent")
            && inputs.is_some_and(|i| i.contains_key("width") && i.contains_key("height"))
        {
            size_nodes.push(node_id);
        }
    }

    result.prompt = resolve_prompt(nodes, &text_encodes);
    result
        .images
        .sort_by(|a, b| node_id_order(&a.node_id, &b.node_id));
    result.size_node = size_nodes
        .into_iter()
        .min_by(|a, b| node_id_order(a, b))
        .map(str::to_string);
    result
}

/// 节点 id 排序：取 `:` 前的首段解析为 u64（解析失败排最后），同值按字符串序。
pub(crate) fn node_id_order(a: &str, b: &str) -> std::cmp::Ordering {
    fn key(id: &str) -> (u64, &str) {
        let head = id.split(':').next().unwrap_or(id);
        (head.parse::<u64>().unwrap_or(u64::MAX), id)
    }
    key(a).cmp(&key(b))
}

/// 连接引用判定：形如 `["<node_id>", <output_idx>]` 的二元数组（API 格式数据流）。
pub(crate) fn is_link_target(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|arr| arr.len() == 2 && arr[0].is_string() && arr[1].as_u64().is_some())
}

/// 收集被连接引用的节点 id 集合：任一节点 `inputs` 中形如
/// `["<node_id>", <idx>]` 的值即是对目标节点输出的一次引用。
pub(crate) fn referenced_nodes(graph: &Value) -> std::collections::BTreeSet<String> {
    match graph.as_object() {
        Some(nodes) => referenced_from_map(nodes),
        None => std::collections::BTreeSet::new(),
    }
}

/// [`referenced_nodes`] 的映射版（供已持有节点映射的调用方复用）。
fn referenced_from_map(
    nodes: &serde_json::Map<String, Value>,
) -> std::collections::BTreeSet<String> {
    let mut referenced = std::collections::BTreeSet::new();
    for node in nodes.values() {
        let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        for value in inputs.values() {
            if is_link_target(value) {
                if let Some(id) = value.get(0).and_then(Value::as_str) {
                    referenced.insert(id.to_string());
                }
            }
        }
    }
    referenced
}

/// prompt 注入点消歧：采样器 `positive` 引用优先，退化唯一 `CLIPTextEncode`。
fn resolve_prompt(
    nodes: &serde_json::Map<String, Value>,
    text_encodes: &[&str],
) -> Option<FieldAddress> {
    for (_node_id, node) in nodes {
        let is_sampler = node
            .get("class_type")
            .and_then(Value::as_str)
            .is_some_and(|c| c.contains("Sampler"));
        if !is_sampler {
            continue;
        }
        let reference = node
            .get("inputs")
            .and_then(|inputs| inputs.get("positive"))
            .and_then(Value::as_array);
        let Some(reference) = reference else {
            continue;
        };
        let Some(target_id) = reference.first().and_then(Value::as_str) else {
            continue;
        };
        let Some(target) = nodes.get(target_id) else {
            continue;
        };
        let is_text_encode = target
            .get("class_type")
            .and_then(Value::as_str)
            .is_some_and(|c| c.starts_with("CLIPTextEncode"));
        if is_text_encode
            && target
                .get("inputs")
                .and_then(Value::as_object)
                .is_some_and(|inputs| inputs.contains_key("text"))
        {
            return Some(FieldAddress::new(target_id, "text"));
        }
    }
    if text_encodes.len() == 1 {
        return Some(FieldAddress::new(text_encodes[0], "text"));
    }
    resolve_unique_long_text(nodes)
}

/// 长文本判定：≥24 字符或含换行。
fn is_long_text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() >= 24 || s.contains('\n'))
}

/// Text 字面量回退（设计文档 comfyui-connection-module-design.md §6.1 修正 1）：
/// H3 等域节点把 prompt 放在 `MiniMaxH3ImageToVideo.prompt` 字段，独立画布用
/// `PrimitiveStringMultiline.value`——均不命中 CLIPTextEncode 规则。取「被引用
/// 节点中唯一的长文本字面量字段」；多个候选则不识别（避免误注入）。
fn resolve_unique_long_text(nodes: &serde_json::Map<String, Value>) -> Option<FieldAddress> {
    let referenced = referenced_from_map(nodes);
    let mut found: Vec<FieldAddress> = Vec::new();
    for (node_id, node) in nodes {
        if !referenced.contains(node_id) {
            continue;
        }
        let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        for (field, value) in inputs {
            if is_long_text(value) {
                found.push(FieldAddress::new(node_id, field));
            }
        }
    }
    if found.len() == 1 {
        found.pop()
    } else {
        None
    }
}

/// 设置节点字段（标准参数注入与寻址覆盖共用）。
pub fn set_field(
    graph: &mut Value,
    node_id: &str,
    field: &str,
    value: Value,
) -> Result<(), ComfyError> {
    let node = graph
        .get_mut(node_id)
        .ok_or_else(|| ComfyError::InvalidWorkflow(format!("寻址失败：节点 {node_id} 不存在")))?;
    let inputs = node
        .get_mut("inputs")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            ComfyError::InvalidWorkflow(format!("寻址失败：节点 {node_id} 无 inputs 对象"))
        })?;
    inputs.insert(field.to_string(), value);
    Ok(())
}

/// 寻址覆盖：`address = "{node_id}.{field}"`（如 `"6.text"`）。
pub fn apply_override(graph: &mut Value, address: &str, value: Value) -> Result<(), ComfyError> {
    let Some((node_id, field)) = address.split_once('.') else {
        return Err(ComfyError::InvalidWorkflow(format!(
            "寻址覆盖地址必须是 `{{node_id}}.{{field}}` 形式: {address}"
        )));
    };
    set_field(graph, node_id, field, value)
}

#[cfg(test)]
#[path = "graph_tests.rs"]
mod tests;
