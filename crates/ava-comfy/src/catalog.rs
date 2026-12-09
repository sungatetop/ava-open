//! 数据流驱动的参数目录识别（设计文档 `comfyui-connection-module-design.md` §6.1）。
//!
//! 识别原则：基于 API 图的数据流判定，而非 class 白名单——
//! 1. **连接排除**：`inputs` 中形如 `["<node_id>", <output_idx>]` 的值是连接引用，非参数；
//! 2. **字面量枚举**：其余 string/int/float/bool 值构成参数目录候选；
//! 3. **分类**：媒体（LoadImage/LoadVideo/LoadAudio）、文本（长字符串字面量）、
//!    种子（字段白名单）、数值·布尔·枚举（COMBO 值域经 object_info 解析）；
//! 4. **排除**：派生表达式、模型 loader、采样/输出技术面（`seed`/`noise_seed`/`steps`
//!    字段白名单可穿透类级排除）；未被任何下游引用的孤儿节点（画布遗留参数）；
//! 5. **命名**：节点 `_meta.title` 语义标题优先；通用默认标题回退生成名
//!    （媒体按节点 id 序 `image`/`image_2`/…，其余用字段名），全目录唯一。

use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::error::ComfyError;
use crate::graph;

/// 媒体输入类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    /// `LoadImage.image`。
    Image,
    /// `LoadVideo.file`。
    Video,
    /// `LoadAudio.audio`。
    Audio,
}

/// 标量参数类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarKind {
    /// 整数。
    Int,
    /// 浮点。
    Float,
    /// 布尔。
    Bool,
    /// COMBO 枚举（值域见 [`CatalogParam::options`]）。
    Enum,
}

/// 参数分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    /// 媒体文件输入。
    Media(MediaType),
    /// 长文本（提示词等；≥24 字符或含换行的字符串字面量，不绑定节点类）。
    Text,
    /// 采样种子（字段白名单 `seed`/`noise_seed`）。
    Seed,
    /// 数值/布尔/枚举标量。
    Scalar(ScalarKind),
}

impl ParamKind {
    /// 目录排序权重（媒体 → 种子 → 文本 → 标量）。
    fn rank(self) -> u8 {
        match self {
            Self::Media(MediaType::Image) => 0,
            Self::Media(MediaType::Video) => 1,
            Self::Media(MediaType::Audio) => 2,
            Self::Seed => 3,
            Self::Text => 4,
            Self::Scalar(_) => 5,
        }
    }
}

/// 参数目录条目：工作流的一个可人控输入字段。
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogParam {
    /// 参数名（语义标题优先；回退名全目录唯一）。
    pub name: String,
    /// 目标节点 id（API 图顶层键）。
    pub node_id: String,
    /// 目标字段名。
    pub field: String,
    /// 分类。
    pub kind: ParamKind,
    /// 工作流文件中的当前值（默认值）。
    pub default: Value,
    /// 枚举值域（仅 [`ScalarKind::Enum`]；来自 object_info COMBO 定义）。
    pub options: Vec<Value>,
    /// 数值范围下界（仅 [`ScalarKind::Int`] / [`ScalarKind::Float`]；
    /// 来自 object_info 规格 `min`，缺失为 `None`）。
    pub min: Option<f64>,
    /// 数值范围上界（仅 [`ScalarKind::Int`] / [`ScalarKind::Float`]；
    /// 来自 object_info 规格 `max`，缺失为 `None`）。
    pub max: Option<f64>,
}

/// 种子字段白名单：穿透类级技术面排除（采样器/调度节点上的 seed 同样识别）。
const SEED_FIELDS: [&str; 2] = ["seed", "noise_seed"];
/// 步数字段白名单：`BasicScheduler.steps` 等调度面上的真实人控步数。
const STEPS_FIELDS: [&str; 1] = ["steps"];

/// 长文本判定：≥24 字符或含换行（H3 域节点 `prompt` 字段与
/// `PrimitiveStringMultiline.value` 统一命中，不绑定节点类）。
fn is_long_text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() >= 24 || s.contains('\n'))
}

/// 整数字面量判定（i64/u64 均接受）。
fn is_integer(value: &Value) -> bool {
    value.is_i64() || value.is_u64()
}

/// 类级技术面排除（启发式名单；`seed`/`noise_seed`/`steps` 白名单字段可穿透）。
fn is_excluded_class(class: &str) -> bool {
    class.contains("MathExpression") // 派生公式（时刻×fps→帧号、时长→总帧）
        || class.contains("Loader") // 模型/资源加载（UNET/CLIP/VAE/LoRA/Checkpoint/Patch…）
        || class.starts_with("Save") // 输出节点（SaveVideo/SaveImage/SaveAudio）
        || class.contains("VideoCombine") // 视频输出封装
        || class == "CreateVideo" // 输出封装（fps/codec 技术面）
        || class.contains("Scheduler") // 调度面
        || class.contains("Sampler") // 采样器选择/高级采样
        || class.contains("Attention") // 注意力后端技术参数
        || class.contains("SigmaShift") // 模型采样位移参数
}

/// 通用默认标题判定：与 class 拆驼峰名一致（忽略空格差异），或属于无语义单词名单。
fn is_generic_title(class: &str, title: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return true;
    }
    let compact = trimmed.to_lowercase().replace(' ', "");
    compact == camel_words(class).replace(' ', "")
        || matches!(compact.as_str(), "int" | "float" | "boolean" | "string")
}

/// class 名拆驼峰并小写（`LoadImage` → `load image`）。
fn camel_words(class: &str) -> String {
    let mut words = String::with_capacity(class.len() + 4);
    for ch in class.chars() {
        if ch.is_ascii_uppercase() && !words.is_empty() {
            words.push(' ');
        }
        words.push(ch.to_ascii_lowercase());
    }
    words
}

/// object_info 中 `class.field` 的输入规格（`["COMBO", {...}]` / `["FLOAT", {...}]`）。
fn input_spec<'a>(object_info: &'a Value, class: &str, field: &str) -> Option<&'a Value> {
    let input = object_info.get(class)?.get("input")?;
    for section in ["required", "optional"] {
        if let Some(spec) = input.get(section).and_then(|s| s.get(field)) {
            return Some(spec);
        }
    }
    None
}

/// object_info 字段规格解析产物。
struct ParsedSpec<'a> {
    /// COMBO 枚举值域（旧式数组 / 新式 `options` 均在此）。
    options: Option<Vec<Value>>,
    /// 类型标签（`"INT"` / `"FLOAT"` / `"BOOLEAN"` / `"STRING"`，COMBO 无）。
    typed: Option<&'a str>,
    /// 数值范围下界（仅 INT/FLOAT 标签的规格携带）。
    min: Option<f64>,
    /// 数值范围上界（仅 INT/FLOAT 标签的规格携带）。
    max: Option<f64>,
}

/// 解析 object_info 字段规格。
///
/// 兼容两种 COMBO 形态（实测 ComfyUI 0.37 object_info）：
/// - 旧式：`[[opt1, opt2, …], {…}]`（spec[0] 为数组）；
/// - 新式：`["COMBO", {"options": [opt1, …]}]`。
///
/// 类型标签为 `spec[0]` 的 `"INT"`/`"FLOAT"`/`"BOOLEAN"`/`"STRING"`（如有）；
/// INT/FLOAT 的数值范围读自 `spec[1]` 的 `min`/`max`（缺失为 `None`）。
fn parse_spec(spec: &Value) -> ParsedSpec<'_> {
    let mut parsed =
        ParsedSpec { options: None, typed: None, min: None, max: None };
    let first = spec.get(0);
    if let Some(options) = first.and_then(Value::as_array) {
        parsed.options = Some(options.clone());
        return parsed;
    }
    let tag = first.and_then(Value::as_str);
    if tag == Some("COMBO") {
        parsed.options = spec
            .get(1)
            .and_then(|s| s.get("options"))
            .and_then(Value::as_array)
            .cloned();
        return parsed;
    }
    if let Some(tag) = tag {
        parsed.typed = Some(tag);
        let second = spec.get(1);
        parsed.min = second.and_then(|s| s.get("min")).and_then(Value::as_f64);
        parsed.max = second.and_then(|s| s.get("max")).and_then(Value::as_f64);
    }
    parsed
}

/// 字段分类：返回 `(分类, 枚举值域)`；`None` 表示不进目录。
///
/// 类型判定优先级：媒体类 → 类级排除 → object_info 类型描述（权威）→
/// 值类型兜底（object_info 缺失的 class）。
fn classify(
    class: &str,
    field: &str,
    value: &Value,
    options: Option<Vec<Value>>,
    typed: Option<&str>,
) -> Option<(ParamKind, Vec<Value>)> {
    // 字段白名单（穿透类级排除，如 `BasicScheduler.steps`、`KSampler.seed`）。
    if SEED_FIELDS.contains(&field) && is_integer(value) {
        return Some((ParamKind::Seed, Vec::new()));
    }
    if STEPS_FIELDS.contains(&field) && is_integer(value) {
        return Some((ParamKind::Scalar(ScalarKind::Int), Vec::new()));
    }
    match (class, field) {
        ("LoadImage", "image") if value.is_string() => {
            return Some((ParamKind::Media(MediaType::Image), Vec::new()));
        }
        ("LoadVideo", "file") if value.is_string() => {
            return Some((ParamKind::Media(MediaType::Video), Vec::new()));
        }
        ("LoadAudio", "audio") if value.is_string() => {
            return Some((ParamKind::Media(MediaType::Audio), Vec::new()));
        }
        _ => {}
    }
    if is_excluded_class(class) {
        return None;
    }
    if let Some(options) = options {
        return Some((ParamKind::Scalar(ScalarKind::Enum), options));
    }
    match typed {
        Some("BOOLEAN") => return Some((ParamKind::Scalar(ScalarKind::Bool), Vec::new())),
        Some("INT") => return Some((ParamKind::Scalar(ScalarKind::Int), Vec::new())),
        Some("FLOAT") => return Some((ParamKind::Scalar(ScalarKind::Float), Vec::new())),
        _ => {}
    }
    match value {
        Value::Bool(_) => Some((ParamKind::Scalar(ScalarKind::Bool), Vec::new())),
        v if is_integer(v) => Some((ParamKind::Scalar(ScalarKind::Int), Vec::new())),
        Value::Number(_) => Some((ParamKind::Scalar(ScalarKind::Float), Vec::new())),
        Value::String(_) if is_long_text(value) => Some((ParamKind::Text, Vec::new())),
        _ => None,
    }
}

/// 回退命名的 base（语义标题不可用时）：媒体按类型，其余用字段名。
fn fallback_base(kind: ParamKind, field: &str) -> String {
    match kind {
        ParamKind::Media(MediaType::Image) => "image".into(),
        ParamKind::Media(MediaType::Video) => "video".into(),
        ParamKind::Media(MediaType::Audio) => "audio".into(),
        ParamKind::Seed => "seed".into(),
        ParamKind::Text => "prompt".into(),
        ParamKind::Scalar(_) => field.to_string(),
    }
}

/// 构建 API 图的参数目录（设计文档 §6.1）。
///
/// `object_info` 用于解析 COMBO 枚举值域；缺失的 class/字段按非枚举处理。
/// 条目排序：媒体 → 种子 → 文本 → 标量，同级按节点 id 数值序 + 字段名。
pub fn build_param_catalog(
    graph: &Value,
    object_info: &Value,
) -> Result<Vec<CatalogParam>, ComfyError> {
    let nodes = graph.as_object().ok_or_else(|| {
        ComfyError::InvalidWorkflow("参数目录识别要求 API 格式 graph（node_id → 节点映射）".into())
    })?;
    let referenced = graph::referenced_nodes(graph);
    let mut ids: Vec<&String> = nodes.keys().collect();
    ids.sort_by(|a, b| graph::node_id_order(a, b));

    struct RawParam {
        semantic: Option<String>,
        kind: ParamKind,
        node_id: String,
        field: String,
        default: Value,
        options: Vec<Value>,
        min: Option<f64>,
        max: Option<f64>,
    }
    let mut raw: Vec<RawParam> = Vec::new();
    for id in ids {
        let node = &nodes[id];
        // 孤儿排除：未被任何下游引用的节点（含画布遗留的重复参数节点）不进目录。
        if !referenced.contains(id) {
            continue;
        }
        let Some(class) = node.get("class_type").and_then(Value::as_str) else {
            continue;
        };
        let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        let title = node
            .get("_meta")
            .and_then(|m| m.get("title"))
            .and_then(Value::as_str);
        let semantic = title
            .filter(|t| !is_generic_title(class, t))
            .map(str::to_string);
        for (field, value) in inputs {
            if graph::is_link_target(value) {
                continue;
            }
            let (options, typed, range) =
                match input_spec(object_info, class, field).map(parse_spec) {
                    Some(ParsedSpec { options, typed, min, max }) => {
                        (options, typed, (min, max))
                    }
                    None => (None, None, (None, None)),
                };
            let Some((kind, options)) = classify(class, field, value, options, typed) else {
                continue;
            };
            // 数值范围仅 Int/Float 附带（Seed/Bool/Enum/Text/Media 不携带）。
            let (min, max) = match kind {
                ParamKind::Scalar(ScalarKind::Int | ScalarKind::Float) => range,
                _ => (None, None),
            };
            raw.push(RawParam {
                semantic: semantic.clone(),
                kind,
                node_id: id.clone(),
                field: field.clone(),
                default: value.clone(),
                options,
                min,
                max,
            });
        }
    }
    raw.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then_with(|| graph::node_id_order(&a.node_id, &b.node_id))
            .then_with(|| a.field.cmp(&b.field))
    });

    // 命名：语义标题优先；同名重复参数（如 3 个 Frame Index (Second)）与回退名
    // 共用 base 计数器生成唯一后缀（`<base>_2`/`<base>_3`）。
    let mut used: HashSet<String> = HashSet::new();
    let mut counters: HashMap<String, usize> = HashMap::new();
    let mut catalog = Vec::with_capacity(raw.len());
    for param in raw {
        let base = param
            .semantic
            .unwrap_or_else(|| fallback_base(param.kind, &param.field));
        let counter = counters.entry(base.clone()).or_insert(0);
        let mut index = *counter;
        *counter += 1;
        let name = loop {
            let candidate = if index == 0 {
                base.clone()
            } else {
                format!("{base}_{}", index + 1)
            };
            if !used.contains(&candidate) {
                break candidate;
            }
            index += 1;
        };
        used.insert(name.clone());
        catalog.push(CatalogParam {
            name,
            node_id: param.node_id,
            field: param.field,
            kind: param.kind,
            default: param.default,
            options: param.options,
            min: param.min,
            max: param.max,
        });
    }
    Ok(catalog)
}

/// 空值域目录（本地判定用）：Text / 媒体 / 种子分类仅依赖图内字面量形态，
/// 不依赖 object_info 值域；供顶层 prompt 注入回退等零网络判定使用。
///
/// # Errors
/// graph 非 API 格式（非对象映射）时返回 [`ComfyError::InvalidWorkflow`]。
pub fn local_catalog(graph: &Value) -> Result<Vec<CatalogParam>, ComfyError> {
    build_param_catalog(graph, &Value::Object(serde_json::Map::new()))
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
