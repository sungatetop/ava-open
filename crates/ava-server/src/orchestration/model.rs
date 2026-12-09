//! 智能体编排数据模型。
//!
//! 面向终端用户的可视化图编排。数据模型三态分离（对齐 FastGPT
//! Template/StoreNodeItem/RuntimeNodeItem 思路）：
//! - **定义态**：`Node`/`Edge`/`OrchestrationGraph`/`OrchestrationSession`，
//!   只含图结构（id/类型/布局/配置），落盘 `<id>.json`；
//! - **运行态**：[`RunState`]（节点状态/输出/缓存/用量/耗时），仅存内存 +
//!   运行落盘 `orchestration/<id>/runs/<runId>/state.json`；
//! - **历史态**：runs 目录三件套（`graph.json` 快照 + `journal.jsonl` 事件 +
//!   `state.json` 终态），保留最近 50 个 run。

use ava_creative::CreativeTaskType;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// 节点类型。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum NodeType {
    Start,
    /// LLM 节点：Prompt + 单轮模型调用（对齐 Dify LlmNode，无工具/无循环）。
    Llm,
    Agent,
    Router,
    Join,
    End,
    KnowledgeBase,
    TextInput,
    TextAssign,
    Image,
    File,
    /// 常量注入赋值节点。
    Assign,
    /// 变量聚合节点（对齐 Dify VARIABLE_AGGREGATOR）：按 sources 顺序取变量池
    /// 首个非空值输出为固定 `output` 端口（多分支汇入时只有命中分支的节点有
    /// 输出，天然「取命中分支」）；无命中输出 Null。
    Aggregator,
    /// 人工输入节点（对齐 Dify human_input，HITL）：渲染表单并暂停运行等待
    /// 用户提交；提交后节点输出 `{fields: values}`，下游增量续跑。
    HumanInput,
    /// 迭代容器节点（对齐 Dify ITERATION）：对 `iterator_path` 数组逐项执行
    /// 子图（`parent_id == 本节点` 的节点集合），每轮输出经 `output_selector`
    /// 收集为数组。子图边界 = parent_id 归属；数据只经迭代节点进出容器。
    Iteration,
    /// 迭代起始子节点（迭代容器自动创建，每轮输出 `{item, index}`，对齐
    /// Dify iteration-start）：不独立执行，由迭代执行器按轮注入输出。
    IterationStart,
    /// 循环/审核节点（next/back 回边）。
    Loop,
    /// LLM 意图识别语义路由。
    SemanticRouter,
    /// HTTP 请求节点（支持模板变量）。
    Http,
    /// 主动抛错节点（触发 on_error 分支）。
    Error,
    // ---- 创作生成家族（12 变体）：serde snake_case 名与
    // `ava_creative::CreativeTaskType` 一致，经 [`creative_task_of`] 映射复用
    // CreativeManager 执行（提交/轮询/落盘），每任务一个节点。
    /// 文生图。
    TextToImage,
    /// 图生图。
    TextImageToImage,
    /// 图像编辑。
    ImageEdit,
    /// 文生视频。
    TextToVideo,
    /// 图生视频。
    TextImageToVideo,
    /// 参考图生视频。
    ReferenceToVideo,
    /// 视频编辑。
    VideoEdit,
    /// 语音克隆。
    VoiceClone,
    /// 语音合成（TTS）。
    TextToSpeech,
    /// 音乐生成。
    MusicGeneration,
    /// 语音识别（ASR）。
    SpeechToText,
    /// 文本处理（走编排 LLM 通道：摘要/翻译/重写/扩写/压缩/格式化）。
    TextProcess,
    /// ComfyUI 工作流执行节点（执行 comfy 工作流库中的工作流，产物路径输出）。
    ComfyWorkflow,
}

/// NodeType → 创作任务类型（生成家族成员；`None` = 非生成节点）。
///
/// 变体与 [`CreativeTaskType`] 同名（serde snake_case 名一致），serde 名
/// 一致性由 `creative_task_of_roundtrip` 单测保证，`serde_json::to_string`
/// 可直接作任务类型 key 使用。
pub(crate) fn creative_task_of(t: &NodeType) -> Option<CreativeTaskType> {
    let task = match t {
        NodeType::TextToImage => CreativeTaskType::TextToImage,
        NodeType::TextImageToImage => CreativeTaskType::TextImageToImage,
        NodeType::ImageEdit => CreativeTaskType::ImageEdit,
        NodeType::TextToVideo => CreativeTaskType::TextToVideo,
        NodeType::TextImageToVideo => CreativeTaskType::TextImageToVideo,
        NodeType::ReferenceToVideo => CreativeTaskType::ReferenceToVideo,
        NodeType::VideoEdit => CreativeTaskType::VideoEdit,
        NodeType::VoiceClone => CreativeTaskType::VoiceClone,
        NodeType::TextToSpeech => CreativeTaskType::TextToSpeech,
        NodeType::MusicGeneration => CreativeTaskType::MusicGeneration,
        NodeType::SpeechToText => CreativeTaskType::SpeechToText,
        NodeType::TextProcess => CreativeTaskType::TextProcess,
        // 非生成家族（其余 20 变体）。
        _ => return None,
    };
    Some(task)
}

impl NodeType {
    /// 节点类型元数据（端口/数据类型/优先级），前端经 node-metadata 端点拉取缓存，
    /// 后端为唯一权威源（避免前后端硬编码分歧）。
    pub fn default_metadata(&self) -> NodeMetadata {
        use PortPriority::{Advanced, Primary};
        match self {
            NodeType::Start => NodeMetadata {
                kind: NodeKind::Assign,
                inputs: vec![],
                outputs: vec![port(
                    "content",
                    PortDataType::String,
                    true,
                    None,
                    "初始输入内容",
                    Primary,
                )],
            },
            NodeType::End => NodeMetadata {
                kind: NodeKind::Sink,
                inputs: vec![port(
                    "data",
                    PortDataType::Object,
                    false,
                    None,
                    "流程结束收集的数据",
                    Primary,
                )],
                outputs: vec![],
            },
            NodeType::TextInput => NodeMetadata {
                kind: NodeKind::Sink,
                inputs: vec![port(
                    "input",
                    PortDataType::String,
                    true,
                    None,
                    "待预览的内容",
                    Primary,
                )],
                outputs: vec![],
            },
            NodeType::TextAssign => NodeMetadata {
                kind: NodeKind::Assign,
                inputs: vec![],
                outputs: vec![port(
                    "content",
                    PortDataType::String,
                    true,
                    None,
                    "赋值的文本内容",
                    Primary,
                )],
            },
            NodeType::KnowledgeBase => NodeMetadata {
                kind: NodeKind::Assign,
                inputs: vec![],
                outputs: vec![port(
                    "kb_id",
                    PortDataType::String,
                    true,
                    None,
                    "选中的知识库 ID",
                    Primary,
                )],
            },
            NodeType::Llm => NodeMetadata {
                kind: NodeKind::Process,
                inputs: vec![
                    port(
                        "prompt",
                        PortDataType::String,
                        true,
                        None,
                        "Prompt 提示词模板（支持变量引用）",
                        Primary,
                    ),
                    port(
                        "model_id",
                        PortDataType::String,
                        false,
                        None,
                        "底层大模型 ID（面板内嵌配置，连线时可覆盖）",
                        Advanced,
                    ),
                ],
                outputs: vec![
                    port(
                        "text",
                        PortDataType::String,
                        true,
                        None,
                        "模型生成的文本响应",
                        Primary,
                    ),
                    port(
                        "usage",
                        PortDataType::Object,
                        true,
                        None,
                        "Token 使用统计",
                        Advanced,
                    ),
                ],
            },
            NodeType::Agent => NodeMetadata {
                kind: NodeKind::Process,
                inputs: vec![
                    port(
                        "agent_id",
                        PortDataType::String,
                        false,
                        None,
                        "绑定的智能体 ID（连线选择器时覆盖 config）",
                        Advanced,
                    ),
                    port(
                        "prompt",
                        PortDataType::String,
                        true,
                        None,
                        "Prompt 提示词",
                        Primary,
                    ),
                    port(
                        "model_id",
                        PortDataType::String,
                        false,
                        None,
                        "底层大模型 ID（面板内嵌配置，连线时可覆盖）",
                        Advanced,
                    ),
                    port(
                        "tools",
                        PortDataType::StringList,
                        false,
                        None,
                        "内置工具集",
                        Advanced,
                    ),
                    port(
                        "mcp_servers",
                        PortDataType::StringList,
                        false,
                        None,
                        "MCP 服务",
                        Advanced,
                    ),
                    port(
                        "skills",
                        PortDataType::StringList,
                        false,
                        None,
                        "智能体技能",
                        Advanced,
                    ),
                    port(
                        "params",
                        PortDataType::Object,
                        false,
                        None,
                        "采样参数覆盖对象（llm_params 节点输出）",
                        Advanced,
                    ),
                ],
                outputs: vec![
                    port(
                        "text",
                        PortDataType::String,
                        true,
                        None,
                        "模型生成的文本响应",
                        Primary,
                    ),
                    port(
                        "usage",
                        PortDataType::Object,
                        true,
                        None,
                        "Token 使用统计",
                        Advanced,
                    ),
                ],
            },
            NodeType::Router => NodeMetadata {
                kind: NodeKind::Control,
                inputs: vec![port(
                    "input",
                    PortDataType::String,
                    true,
                    None,
                    "待路由的输入数据",
                    Primary,
                )],
                // 分支端口（IF/ELIF/ELSE）由 config.branches 在前端动态生成（id 即
                // sourceHandle），元数据只保留透传数据口（advanced），避免与动态端口重复。
                outputs: vec![port(
                    "output",
                    PortDataType::String,
                    false,
                    None,
                    "透传数据（进阶）",
                    Advanced,
                )],
            },
            NodeType::SemanticRouter => NodeMetadata {
                kind: NodeKind::Control,
                inputs: vec![port(
                    "input",
                    PortDataType::String,
                    true,
                    None,
                    "待分发的输入内容",
                    Primary,
                )],
                outputs: vec![port(
                    "output",
                    PortDataType::String,
                    true,
                    None,
                    "匹配分支的输出",
                    Primary,
                )],
            },
            NodeType::Loop => NodeMetadata {
                kind: NodeKind::Control,
                inputs: vec![
                    port(
                        "input",
                        PortDataType::Object,
                        true,
                        None,
                        "主流程输入",
                        Primary,
                    ),
                    port(
                        "feedback",
                        PortDataType::Object,
                        false,
                        None,
                        "反馈/打回内容",
                        Primary,
                    ),
                ],
                outputs: vec![
                    port(
                        "next",
                        PortDataType::Object,
                        true,
                        None,
                        "通过后的下一步",
                        Primary,
                    ),
                    port(
                        "back",
                        PortDataType::Object,
                        false,
                        None,
                        "打回/重试路径",
                        Primary,
                    ),
                ],
            },
            NodeType::Join => NodeMetadata {
                kind: NodeKind::Control,
                inputs: vec![port(
                    "inputs",
                    PortDataType::Array,
                    true,
                    None,
                    "待合并的多个输入",
                    Primary,
                )],
                outputs: vec![port(
                    "output",
                    PortDataType::Object,
                    true,
                    None,
                    "合并后的数据",
                    Primary,
                )],
            },
            NodeType::Assign => NodeMetadata {
                kind: NodeKind::Assign,
                inputs: vec![],
                outputs: vec![port(
                    "value",
                    PortDataType::Object,
                    true,
                    None,
                    "赋值输出内容",
                    Primary,
                )],
            },
            NodeType::Aggregator => NodeMetadata {
                kind: NodeKind::Process,
                inputs: vec![],
                outputs: vec![port(
                    "output",
                    PortDataType::Object,
                    true,
                    None,
                    "聚合输出：按 sources 顺序取首个非空值",
                    Primary,
                )],
            },
            NodeType::HumanInput => NodeMetadata {
                kind: NodeKind::Control,
                inputs: vec![port(
                    "input",
                    PortDataType::String,
                    false,
                    None,
                    "提示上下文（可选，进阶）",
                    Advanced,
                )],
                outputs: vec![port(
                    "submitted",
                    PortDataType::Object,
                    true,
                    None,
                    "用户提交的表单值（{fields: values}）",
                    Primary,
                )],
            },
            NodeType::Iteration => NodeMetadata {
                kind: NodeKind::Control,
                inputs: vec![port(
                    "input",
                    PortDataType::Object,
                    false,
                    None,
                    "主流程输入（可选，仅表达执行顺序；数据经 iterator_path 从变量池取）",
                    Advanced,
                )],
                outputs: vec![port(
                    "output",
                    PortDataType::Array,
                    true,
                    None,
                    "每轮输出按序收集的数组（flatten 时拍平一层）",
                    Primary,
                )],
            },
            NodeType::IterationStart => NodeMetadata {
                kind: NodeKind::Assign,
                inputs: vec![],
                outputs: vec![
                    port(
                        "item",
                        PortDataType::Object,
                        true,
                        None,
                        "本轮迭代的元素",
                        Primary,
                    ),
                    port(
                        "index",
                        PortDataType::Int,
                        true,
                        None,
                        "本轮下标（0 起）",
                        Primary,
                    ),
                ],
            },
            NodeType::Http => NodeMetadata {
                kind: NodeKind::Process,
                inputs: vec![
                    port(
                        "url",
                        PortDataType::String,
                        true,
                        None,
                        "请求 URL（支持模板变量 {{input.field}}）",
                        Primary,
                    ),
                    port(
                        "method",
                        PortDataType::String,
                        false,
                        Some(serde_json::json!("GET")),
                        "HTTP 方法（GET/POST/PUT/DELETE）",
                        Primary,
                    ),
                    port(
                        "headers",
                        PortDataType::Object,
                        false,
                        None,
                        "请求头 JSON 对象",
                        Advanced,
                    ),
                    port(
                        "body",
                        PortDataType::Object,
                        false,
                        None,
                        "请求体 JSON 对象（POST/PUT 使用）",
                        Advanced,
                    ),
                    port(
                        "timeout_ms",
                        PortDataType::Int,
                        false,
                        Some(serde_json::json!(30000)),
                        "超时毫秒数（默认 30000）",
                        Advanced,
                    ),
                ],
                outputs: vec![
                    port(
                        "status",
                        PortDataType::Int,
                        true,
                        None,
                        "HTTP 响应状态码",
                        Primary,
                    ),
                    port(
                        "body",
                        PortDataType::Object,
                        true,
                        None,
                        "成功响应体（2xx 时 __matched_port=body）",
                        Primary,
                    ),
                    port(
                        "error",
                        PortDataType::Object,
                        true,
                        None,
                        "错误响应体（非 2xx 时 __matched_port=error）",
                        Primary,
                    ),
                    port(
                        "headers",
                        PortDataType::Object,
                        true,
                        None,
                        "响应头 JSON 对象",
                        Advanced,
                    ),
                ],
            },
            NodeType::Error => NodeMetadata {
                kind: NodeKind::Process,
                inputs: vec![port(
                    "message",
                    PortDataType::String,
                    true,
                    None,
                    "错误消息（支持模板变量 {{input.field}}）",
                    Primary,
                )],
                outputs: vec![],
            },
            NodeType::Image | NodeType::File => NodeMetadata {
                kind: NodeKind::Assign,
                inputs: vec![],
                outputs: vec![port(
                    "output",
                    PortDataType::String,
                    true,
                    None,
                    "文件路径",
                    Primary,
                )],
            },
            // ---- 创作生成家族（端口契约见 docs/design/orchestration-creative-nodes-design.md §5.4）----
            NodeType::TextToImage => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![port(
                    "prompt",
                    PortDataType::String,
                    true,
                    None,
                    "生成提示词（支持 {{#node.var#}} 引用）",
                    Primary,
                )]),
                outputs: creative_image_outputs(),
            },
            NodeType::TextImageToImage | NodeType::ImageEdit => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![
                    port(
                        "prompt",
                        PortDataType::String,
                        true,
                        None,
                        "生成/编辑提示词",
                        Primary,
                    ),
                    port(
                        "image_path",
                        PortDataType::Image,
                        true,
                        None,
                        "输入图片（上游连线提供：本地路径/URL）",
                        Primary,
                    ),
                ]),
                outputs: creative_image_outputs(),
            },
            NodeType::TextToVideo => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![port(
                    "prompt",
                    PortDataType::String,
                    true,
                    None,
                    "生成提示词（支持 {{#node.var#}} 引用）",
                    Primary,
                )]),
                outputs: creative_video_outputs(),
            },
            NodeType::TextImageToVideo | NodeType::ReferenceToVideo => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![
                    port(
                        "prompt",
                        PortDataType::String,
                        true,
                        None,
                        "生成提示词",
                        Primary,
                    ),
                    port(
                        "image_path",
                        PortDataType::Image,
                        true,
                        None,
                        "首帧/参考图片（上游连线提供：本地路径/URL）",
                        Primary,
                    ),
                ]),
                outputs: creative_video_outputs(),
            },
            NodeType::VideoEdit => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![
                    port(
                        "prompt",
                        PortDataType::String,
                        true,
                        None,
                        "编辑指令",
                        Primary,
                    ),
                    port(
                        "video_path",
                        PortDataType::File,
                        true,
                        None,
                        "输入视频（上游连线提供：本地路径/URL）",
                        Primary,
                    ),
                ]),
                outputs: creative_video_outputs(),
            },
            NodeType::VoiceClone => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![port(
                    "audio_path",
                    PortDataType::File,
                    true,
                    None,
                    "参考音频（上游连线提供：本地路径/URL）",
                    Primary,
                )]),
                outputs: creative_audio_outputs(),
            },
            NodeType::TextToSpeech => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![
                    port(
                        "prompt",
                        PortDataType::String,
                        true,
                        None,
                        "待合成的文本",
                        Primary,
                    ),
                    port(
                        "voice",
                        PortDataType::String,
                        false,
                        None,
                        "音色（缺省用供应商默认）",
                        Advanced,
                    ),
                ]),
                outputs: creative_audio_outputs(),
            },
            NodeType::MusicGeneration => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![port(
                    "prompt",
                    PortDataType::String,
                    true,
                    None,
                    "音乐描述（支持 {{#node.var#}} 引用）",
                    Primary,
                )]),
                outputs: creative_audio_outputs(),
            },
            NodeType::SpeechToText => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![port(
                    "audio_path",
                    PortDataType::File,
                    true,
                    None,
                    "待转写音频（上游连线提供：本地路径/URL）",
                    Primary,
                )]),
                // 供应商以转写文档（URL→本地文件）形式返回结果，text 端口承载
                // 本地转写文件路径（与创作画布行为一致）。
                outputs: vec![port(
                    "text",
                    PortDataType::String,
                    true,
                    None,
                    "转写结果（本地转写文件路径）",
                    Primary,
                )],
            },
            NodeType::TextProcess => NodeMetadata {
                kind: NodeKind::Process,
                inputs: creative_inputs(vec![port(
                    "text",
                    PortDataType::String,
                    true,
                    None,
                    "待处理文本（支持 {{#node.var#}} 引用）",
                    Primary,
                )]),
                outputs: vec![
                    port(
                        "text",
                        PortDataType::String,
                        true,
                        None,
                        "处理后的文本",
                        Primary,
                    ),
                    port(
                        "usage",
                        PortDataType::Object,
                        true,
                        None,
                        "Token 使用统计",
                        Advanced,
                    ),
                ],
            },
            NodeType::ComfyWorkflow => NodeMetadata {
                kind: NodeKind::Process,
                inputs: vec![
                    port(
                        "workflow",
                        PortDataType::String,
                        true,
                        None,
                        "工作流名（comfy 工作流库；连线时覆盖 config）",
                        Primary,
                    ),
                    port(
                        "prompt",
                        PortDataType::String,
                        false,
                        None,
                        "正向提示词（支持 {{#node.var#}} 引用，覆盖工作流默认）",
                        Primary,
                    ),
                    port(
                        "image",
                        PortDataType::Image,
                        false,
                        None,
                        "输入图片（本地路径/URL，按序填充工作流图片槽位）",
                        Primary,
                    ),
                    port(
                        "seed",
                        PortDataType::Int,
                        false,
                        None,
                        "种子（覆盖工作流默认）",
                        Advanced,
                    ),
                    port(
                        "width",
                        PortDataType::Int,
                        false,
                        None,
                        "latent 宽度（与 height 须同时提供）",
                        Advanced,
                    ),
                    port(
                        "height",
                        PortDataType::Int,
                        false,
                        None,
                        "latent 高度（与 width 须同时提供）",
                        Advanced,
                    ),
                ],
                outputs: vec![
                    port(
                        "outputs",
                        PortDataType::Array,
                        true,
                        None,
                        "产物列表 [{kind, path}]（image/video/audio）",
                        Primary,
                    ),
                    port(
                        "prompt_id",
                        PortDataType::String,
                        true,
                        None,
                        "ComfyUI 实例任务 id",
                        Advanced,
                    ),
                    port(
                        "image_path",
                        PortDataType::Image,
                        true,
                        None,
                        "首个图片产物本地路径（无图片产物时缺省）",
                        Advanced,
                    ),
                ],
            },
        }
    }
}

/// 端口构造辅助函数。
#[allow(clippy::too_many_arguments)]
fn port(
    name: &str,
    data_type: PortDataType,
    required: bool,
    default_value: Option<serde_json::Value>,
    description: &str,
    priority: PortPriority,
) -> Port {
    Port {
        name: name.to_string(),
        data_type,
        required,
        default_value,
        description: Some(description.to_string()),
        priority: Some(priority),
    }
}

/// 创作生成家族输入端口组：primary 端口 + Advanced 覆盖口（provider/model_id，
/// 连线可覆盖 config）。
fn creative_inputs(primary: Vec<Port>) -> Vec<Port> {
    use PortPriority::Advanced;
    let mut ports = primary;
    ports.extend([
        port(
            "provider",
            PortDataType::String,
            false,
            None,
            "创作供应商 id（连线时覆盖 config）",
            Advanced,
        ),
        port(
            "model_id",
            PortDataType::String,
            false,
            None,
            "生成模型（连线时覆盖 config）",
            Advanced,
        ),
    ]);
    ports
}

/// 创作生成家族图片产出端口组。
fn creative_image_outputs() -> Vec<Port> {
    use PortPriority::{Advanced, Primary};
    vec![
        port(
            "image_path",
            PortDataType::Image,
            true,
            None,
            "生成的图片本地路径",
            Primary,
        ),
        port(
            "image_url",
            PortDataType::String,
            true,
            None,
            "供应商原始图片 URL",
            Advanced,
        ),
    ]
}

/// 创作生成家族视频产出端口组。
fn creative_video_outputs() -> Vec<Port> {
    use PortPriority::{Advanced, Primary};
    vec![
        port(
            "video_path",
            PortDataType::File,
            true,
            None,
            "生成的视频本地路径",
            Primary,
        ),
        port(
            "video_url",
            PortDataType::String,
            true,
            None,
            "供应商原始视频 URL",
            Advanced,
        ),
    ]
}

/// 创作生成家族音频产出端口组。
fn creative_audio_outputs() -> Vec<Port> {
    use PortPriority::{Advanced, Primary};
    vec![
        port(
            "audio_path",
            PortDataType::File,
            true,
            None,
            "生成的音频本地路径",
            Primary,
        ),
        port(
            "audio_url",
            PortDataType::String,
            true,
            None,
            "供应商原始音频 URL",
            Advanced,
        ),
    ]
}

/// 节点类别（assign 注入 / process 处理 / sink 汇聚 / control 控制）。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Assign,
    Process,
    Sink,
    Control,
}

/// 端口数据类型。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PortDataType {
    String,
    Int,
    Float,
    Boolean,
    Object,
    Array,
    File,
    Image,
    /// 字符串数组（tools/mcp_servers/skills/kb_ids 等列表型配置）。
    #[serde(rename = "string[]")]
    StringList,
}

/// 端口优先级：primary 默认显示 / advanced 折叠（前端渐进式披露）。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PortPriority {
    Primary,
    Advanced,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Port {
    pub name: String,
    pub data_type: PortDataType,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<PortPriority>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NodeMetadata {
    pub kind: NodeKind,
    pub inputs: Vec<Port>,
    pub outputs: Vec<Port>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
    /// 人工输入节点暂停等待用户提交（HITL；提交端点回填后置 Completed）。
    AwaitingInput,
}

/// 图节点（**定义态**：只含图结构，运行状态/结果见 [`RunState`]）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Node {
    pub id: String,
    pub node_type: NodeType,
    pub label: String,
    pub config: Option<serde_json::Value>,
    pub position: Position,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<NodeMetadata>,
    /// 迭代容器从属（对齐 Dify 子节点 `parentId`）：Some(容器 id) 表示本节点
    /// 在该 Iteration 子图内；容器外节点（含 Iteration 自身）恒为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
}

impl Node {
    /// 构造定义态节点（无配置/元数据）。
    pub fn new(id: &str, node_type: NodeType, label: &str, position: Position) -> Self {
        Self {
            id: id.to_string(),
            node_type,
            label: label.to_string(),
            config: None,
            position,
            metadata: None,
            parent_id: None,
        }
    }

    /// 是否为迭代容器子节点（子图成员，不参与顶层调度）。
    pub fn is_child(&self) -> bool {
        self.parent_id.is_some()
    }

    /// 从 config 顶层解析错误策略（对齐 Dify `error_strategy`/`default_value`/
    /// `retry_config`），缺省 none/不重试。
    pub fn error_policy(&self) -> ErrorPolicy {
        self.config
            .as_ref()
            .and_then(|c| serde_json::from_value(c.clone()).ok())
            .unwrap_or_default()
    }

    /// 节点结构化输出声明（LLM `output_schema` / Agent `declared_outputs`，
    /// 其余类型为空表）：validate_graph 校验与 executor fail-branch 判定共用。
    pub fn declared_outputs(&self) -> Vec<DeclaredOutputDef> {
        match self.node_type {
            NodeType::Llm => self
                .config
                .as_ref()
                .and_then(|c| serde_json::from_value::<LlmNodeConfig>(c.clone()).ok())
                .and_then(|c| c.output_schema),
            NodeType::Agent => self
                .config
                .as_ref()
                .and_then(|c| serde_json::from_value::<AgentNodeConfig>(c.clone()).ok())
                .and_then(|c| c.declared_outputs),
            _ => None,
        }
        .unwrap_or_default()
    }

    /// End 节点输出变量声明（对齐 Dify `EndNodeData.outputs`，非 End 节点为
    /// 空表）：validate_graph 校验与 EndHandler 收集共用。
    pub fn end_outputs(&self) -> Vec<EndOutputDef> {
        match self.node_type {
            NodeType::End => self
                .config
                .as_ref()
                .and_then(|c| serde_json::from_value::<EndNodeConfig>(c.clone()).ok())
                .and_then(|c| c.outputs),
            _ => None,
        }
        .unwrap_or_default()
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Edge {
    pub id: String,
    pub source: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 输出端口（含 `__on_error__` 错误边与控制分支端口）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_port: Option<String>,
    /// 输入端口（数据流映射键名）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_port: Option<String>,
    /// Loop 合法回边标记（环检测豁免）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_back_edge: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct OrchestrationGraph {
    /// 图结构版本（破坏性演进时的迁移通道；当前恒为 1）。
    #[serde(default = "default_graph_version")]
    pub version: u32,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
    /// 图级环境变量（对齐 Dify workflow `environment_variables` 持久化列；
    /// 随图定义持久化，版本快照天然携带，第一版为明文常量）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment_variables: Vec<EnvVar>,
}

fn default_graph_version() -> u32 {
    1
}

impl Default for OrchestrationGraph {
    fn default() -> Self {
        Self {
            version: default_graph_version(),
            nodes: Vec::new(),
            edges: Vec::new(),
            environment_variables: Vec::new(),
        }
    }
}

/// 图级环境变量（对齐 Dify `EnvironmentVariable`：图定义随图保存，全节点可
/// 经 `{{#env.<name>#}}` 引用；name 须匹配 `^[A-Za-z_][A-Za-z0-9_]*$` 且唯一）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct EnvVar {
    /// 变量名（env 命名空间内的键）。
    pub name: String,
    /// 变量值（第一版为明文常量，支持任意 JSON 值）。
    pub value: Value,
}

/// 变量池命名空间虚拟节点 id（对齐 Dify `variable_prefixes` 的 `[env, x]` /
/// `[conversation, x]` 分段寻址）：播种进变量池后与 `[node_id, var]` 同构，
/// 模板 `{{#env.x#}}` / `{{#conversation.x#}}` 复用现有点号路径解析。真实
/// 节点不得占用这两个 id（validate_graph 拒绝）。
pub const ENV_NODE_ID: &str = "env";
pub const CONVERSATION_NODE_ID: &str = "conversation";

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    #[default]
    Idle,
    Running,
    Completed,
    Failed,
    /// 进程崩溃遗留的 Running：重启后由增量执行（force_rerun=false）修正。
    Interrupted,
    /// 跑完但有节点经错误策略恢复（fail-branch/default-value），对齐 Dify
    /// `WorkflowStatus.PARTIAL_SUCCEEDED`。
    PartialSucceeded,
    /// 人工输入节点暂停等待用户提交（HITL）：执行循环提前退出，恢复即
    /// 提交端点回填 + 增量续跑（对齐 Dify GraphRunPausedEvent 语义）。
    AwaitingInput,
}

/// 发布元信息（对齐 Dify published 语义：draft 可随意编辑，invoke 一律运行
/// 发布快照；再次 publish 才生效新版本）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct PublishInfo {
    /// 发布版本（每次发布 +1，会话内单调）。
    pub version: u32,
    /// 发布时间（RFC3339）。
    pub published_at: String,
    /// 输入模式：从 Start 节点 config.variables 提取（调用方据此渲染输入表单，
    /// 对齐 Dify 用户输入表单 user_input_form）。
    pub input_schema: Vec<StartVariableDef>,
    /// 发布说明（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 发布快照（`<sessionId>/published.json`）：不可变图 + 发布元信息。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PublishedSnapshot {
    pub publish: PublishInfo,
    pub graph: OrchestrationGraph,
}

/// 版本历史摘要（列表 DTO；图快照经 load_version 按需读取）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct VersionSummary {
    pub publish: PublishInfo,
    /// 快照图节点数（列表徽标展示）。
    pub node_count: usize,
    /// 快照图边数。
    pub edge_count: usize,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct OrchestrationSession {
    pub id: String,
    pub name: String,
    /// 编排用途描述（可选）：创建/编辑时填写，Agent 经工具发现编排时
    /// 依据该描述判断各编排的用途（对齐 Dify App description）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 独立物理隔离工作空间（节点会话/文件产物落点）。
    pub workspace_path: String,
    pub graph: OrchestrationGraph,
    pub status: SessionStatus,
    pub created_at: String,
    pub updated_at: String,
    /// 整图 token 用量聚合（所有 Agent 节点累计）。
    #[serde(default)]
    pub total_usage: UsageStats,
    /// 发布信息（None = 未发布；快照图在 `<sessionId>/published.json`）。
    #[serde(default)]
    pub publish: Option<PublishInfo>,
    /// 会话级会话变量（对齐 Dify workflow `conversation_variables`：跨 run
    /// 存续，assign 节点写回，run 收尾同步落盘到会话 JSON）。
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub conversation_variables: HashMap<String, Value>,
}

/// token 用量统计（与 `turn_end` 事件的 UsageSnapshot 口径一致）。
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct UsageStats {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

impl UsageStats {
    /// 从 JSON 对象提取 usage（Agent 节点输出格式）。
    pub fn from_value(v: &serde_json::Value) -> Option<Self> {
        let prompt = v
            .get("prompt_tokens")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let completion = v
            .get("completion_tokens")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let total = v
            .get("total_tokens")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if prompt == 0 && completion == 0 && total == 0 {
            None
        } else {
            Some(Self {
                prompt_tokens: prompt,
                completion_tokens: completion,
                total_tokens: total,
            })
        }
    }

    /// 累加另一组用量。
    pub fn add(&mut self, other: &UsageStats) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
    }
}

/// 图级可观测性事件 payload（start/progress/end 三阶段，供 WS 推送进度条）。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct GraphProgress {
    pub session_id: String,
    pub phase: GraphPhase,
    pub status: SessionStatus,
    pub total_nodes: usize,
    pub completed_nodes: usize,
    pub failed_nodes: usize,
    pub current_node_id: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum GraphPhase {
    Start,
    Progress,
    End,
}

// ---------------------------------------------------------------------------
// 运行态（RunState）与运行历史（journal / run 三件套）
// ---------------------------------------------------------------------------

/// 一次编排运行的**运行态**（与图定义分离，对齐 FastGPT RuntimeNodeItem）。
///
/// 仅存内存 + 运行落盘（`orchestration/<id>/runs/<runId>/state.json`），
/// `OrchestrationSession.graph` 不再承载节点运行信息；增量执行
/// （force_rerun=false）从上一次 run 的 state 播种（Completed 缓存保留）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RunState {
    /// 运行 id（节点会话缓存按 run 隔离）。
    pub run_id: String,
    /// 运行级状态。
    pub status: SessionStatus,
    /// 节点状态 map（未出现的节点视为 Pending）。
    #[serde(default)]
    pub node_status: HashMap<String, NodeStatus>,
    /// 节点错误 map（node_id → 错误消息）。
    #[serde(default)]
    pub node_errors: HashMap<String, String>,
    /// 节点输出 map（增量恢复缓存 + 下游输入来源）。
    #[serde(default)]
    pub node_outputs: HashMap<String, Value>,
    /// 增量执行缓存版本（Completed 节点命中缓存时跳过重跑）。
    #[serde(default)]
    pub cache_versions: HashMap<String, String>,
    /// Loop 节点迭代计数：back 递增 / next 重置，达 max_retries 强制 next。
    #[serde(default)]
    pub iterations: HashMap<String, i32>,
    /// 本次运行累计 token 用量。
    #[serde(default)]
    pub usage: UsageStats,
    /// 节点执行耗时（毫秒）。
    #[serde(default)]
    pub node_durations_ms: HashMap<String, u64>,
    /// 节点级 token 用量（按节点归因）。
    #[serde(default)]
    pub node_usage: HashMap<String, UsageStats>,
    /// 本次运行入参（增量播种比对：入参变化即全量重置，避免新 inputs 被上
    /// 一 run 的 Completed 缓存静默吞掉）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_inputs: Option<Value>,
    /// 运行开始时间（RFC3339）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// 运行结束时间（RFC3339）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

impl RunState {
    /// 全新运行态：全部节点 Pending。
    pub fn fresh(run_id: &str, graph: &OrchestrationGraph) -> Self {
        Self::seeded(run_id, graph, None, false)
    }

    /// 从上次运行播种：`force_rerun=false` 时保留 Completed 节点的
    /// 输出/缓存/迭代计数（增量执行），其余重置 Pending。
    pub fn seeded(
        run_id: &str,
        graph: &OrchestrationGraph,
        prev: Option<&RunState>,
        force_rerun: bool,
    ) -> Self {
        let prev = if force_rerun { None } else { prev };
        let mut st = Self {
            run_id: run_id.to_string(),
            status: SessionStatus::Running,
            ..Default::default()
        };
        for node in &graph.nodes {
            let mut retained: Option<(&NodeStatus, Option<Value>, Option<String>, i32)> = None;
            if let Some(p) = prev {
                match p.node_status.get(&node.id) {
                    Some(NodeStatus::Completed) => {
                        retained = Some((
                            &NodeStatus::Completed,
                            p.node_outputs.get(&node.id).cloned(),
                            p.cache_versions.get(&node.id).cloned(),
                            p.iterations.get(&node.id).copied().unwrap_or(0),
                        ));
                    }
                    // 崩溃恢复/上次失败：重置重跑；Skipped 恢复为 Pending；
                    // AwaitingInput（未提交即重新 run）同样重置重跑。
                    Some(NodeStatus::Running)
                    | Some(NodeStatus::Failed)
                    | Some(NodeStatus::Skipped)
                    | Some(NodeStatus::AwaitingInput)
                    | Some(NodeStatus::Pending)
                    | None => {}
                }
            }
            match retained {
                Some((status, output, cache, iteration)) => {
                    st.node_status.insert(node.id.clone(), status.clone());
                    if let Some(o) = output {
                        st.node_outputs.insert(node.id.clone(), o);
                    }
                    if let Some(c) = cache {
                        st.cache_versions.insert(node.id.clone(), c);
                    }
                    if iteration > 0 {
                        st.iterations.insert(node.id.clone(), iteration);
                    }
                }
                None => {
                    st.node_status.insert(node.id.clone(), NodeStatus::Pending);
                }
            }
        }
        st
    }

    /// 合并全部节点输出的声明结构化结果（`structured` 对象）为 `{name: value}`
    /// 扁平 map（invoke / OrchestrationRun 的 Agent 消费契约；对齐 Dify
    /// workflow outputs 语义）。无任何声明输出时返回空 map。
    pub fn structured_outputs(&self) -> serde_json::Map<String, Value> {
        let mut merged = serde_json::Map::new();
        for output in self.node_outputs.values() {
            if let Some(Value::Object(fields)) = output.get("structured") {
                for (name, value) in fields {
                    merged.insert(name.clone(), value.clone());
                }
            }
        }
        merged
    }
}

impl Default for RunState {
    fn default() -> Self {
        Self {
            run_id: String::new(),
            status: SessionStatus::Idle,
            node_status: HashMap::new(),
            node_errors: HashMap::new(),
            node_outputs: HashMap::new(),
            cache_versions: HashMap::new(),
            iterations: HashMap::new(),
            usage: UsageStats::default(),
            node_durations_ms: HashMap::new(),
            node_usage: HashMap::new(),
            start_inputs: None,
            started_at: None,
            finished_at: None,
        }
    }
}

/// 运行 journal 事件（append-only，`runs/<runId>/journal.jsonl`）。
///
/// 节点生命周期事件由 executor 写入；`ToolCall`/`AgentDelta` 经 Agent 节点
/// 引擎事件挂点实时写入（WS 同步推送）；`InteractionRequest` 为 Phase 4 交互
/// 预留格式（先落定 schema，保证 journal 可重放）。
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunJournalEvent {
    NodeStarted {
        node_id: String,
        ts: String,
    },
    NodeCompleted {
        node_id: String,
        ts: String,
        duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<UsageStats>,
    },
    NodeFailed {
        node_id: String,
        ts: String,
        error: String,
    },
    ToolCall {
        node_id: String,
        ts: String,
        tool: String,
        /// started / finished
        phase: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },
    AgentDelta {
        node_id: String,
        seq: u64,
        delta: String,
    },
    InteractionRequest {
        node_id: String,
        ts: String,
        request: Value,
    },
    /// HITL：human_input 节点暂停等待用户提交（执行循环退出前落盘）。
    HumanInputRequested {
        node_id: String,
        ts: String,
        /// 渲染后的提示文本（已做模板引用替换）。
        prompt: String,
        /// 表单字段定义（前端据此渲染输入控件）。
        fields: Vec<HumanField>,
    },
    /// HITL：用户提交表单（提交端点回填节点输出后落盘）。
    HumanInputSubmitted {
        node_id: String,
        ts: String,
        /// 用户提交的键值对（`field.key → value`）。
        values: serde_json::Map<String, Value>,
    },
    /// 迭代容器单轮结束（round 从 0 起；completed / failed）。
    IterationRound {
        node_id: String,
        ts: String,
        round: u32,
        total: u32,
        status: String,
    },
}

/// 运行摘要（列表 DTO，来自 state.json）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RunSummary {
    pub run_id: String,
    pub status: SessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub usage: UsageStats,
}

/// 运行详情（journal 回放 + 终态）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RunDetail {
    pub state: RunState,
    pub journal: Vec<RunJournalEvent>,
}

// ---------------------------------------------------------------------------
// 各节点类型配置（存于 Node.config，serde Value 反序列化）
// ---------------------------------------------------------------------------

/// 编排节点 LLM 调用请求（handler 构造，经 OrchestrationService 执行）。
///
/// 字段与引擎覆盖点一一对应：model/温度/max_tokens/工具面/取消。Agent 节点传
/// 全部配置；语义路由/Loop 判定传空工具白名单（全禁）+ system_prompt。
#[derive(Debug, Clone, Default)]
pub struct NodeLlmRequest {
    /// 发起调用的节点 id（节点会话缓存键的一部分）。
    pub node_id: String,
    /// 编排会话的独立工作空间（节点聊天会话落点）。
    pub workspace: std::path::PathBuf,
    /// 本次执行的 run id（节点会话缓存按 run 隔离，上下文不跨运行累积）。
    pub run_id: String,
    /// 广场智能体绑定（编译其系统提示词）。
    pub agent_id: Option<String>,
    /// 显式系统提示词（语义路由/Loop 判定）；优先级高于 agent_id。
    pub system_prompt: Option<String>,
    /// 底层模型 id。
    pub model_id: Option<String>,
    /// 提示词（已经输入策略链处理）。
    pub prompt: String,
    /// 采样温度。
    pub temperature: Option<f32>,
    /// 最大输出 token。
    pub max_tokens: Option<i32>,
    /// 工具白名单：None = 默认面（全量减编排域高危工具）；Some(list) = 仅 list。
    pub tools: Option<Vec<String>>,
    /// MCP server 白名单（Agent 节点级收敛）：None = 不限制（默认全部已连
    /// server）；Some(list) = 仅列出 server 的 `mcp__<server>__*` 工具可见可执行。
    pub mcp_servers: Option<Vec<String>>,
    /// 节点挂载技能（Agent 节点级）：以提示词注记声明可用技能面（经 `Skill`
    /// 工具调用，ava 渐进式披露语义；工具白名单含 `Skill` 才可实际调用）。
    pub skills: Option<Vec<String>>,
    /// 节点级超时毫秒（None = 默认 300s）。
    pub timeout_ms: Option<u64>,
    /// 节点多模态输入图像（Start 节点 image 变量系统级收集，对齐 Dify
    /// `sys.files` 语义，不依赖连线）：经 `build_user_input` 映射为
    /// `InputContentBlock::Image` 进入引擎回合。
    pub images: Vec<crate::sessions::AttachmentInput>,
    /// 工具调用轨迹回流通道（Agent 节点 journal 挂点；None = 不采集）。
    pub tool_events: Option<tokio::sync::mpsc::UnboundedSender<super::turn::ToolCallTrace>>,
    /// 模型流式文本增量回流通道（Agent 节点流式预览/journal 挂点；None = 不采集）。
    pub delta_events: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    /// 结构化输出契约指令（LLM 节点声明输出非空时注入）：追加到有效系统
    /// 提示词末尾，要求模型最终回答仅含符合声明 schema 的 JSON 对象。
    pub output_contract: Option<String>,
    /// 结构化输出工具参数 schema（Agent 节点声明输出非空时）：注册表追加
    /// 合成工具 `SubmitOutput`，模型经工具调用提交最终结构化输出（对齐 Dify
    /// agent_v2 工具化输出路径）。`None` = 无输出工具。
    pub output_tool: Option<Value>,
}

impl NodeLlmRequest {
    /// 默认节点级超时（毫秒）。
    pub const DEFAULT_TIMEOUT_MS: u64 = 300_000;

    /// 有效超时时长。
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_ms.unwrap_or(Self::DEFAULT_TIMEOUT_MS))
    }
}

/// 结构化输出变量类型（对齐 Dify `DeclaredOutputType`，裁剪 file 后的顶层类型）。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OutputVarType {
    String,
    Number,
    Boolean,
    Object,
    Array,
}

/// 逐输出失败动作（对齐 Dify `OutputErrorStrategy`）。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputFailureAction {
    /// 节点失败（走既有 error 路由）。
    #[default]
    Stop,
    /// 用 `default_value` 替换失败输出，节点成功。
    UseDefault,
    /// 节点失败并强制走 fail 分支（终态合并时优先级最高）。
    FailBranch,
}

/// 逐输出重试配置（对齐 Dify `DeclaredOutputRetryConfig`）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct OutputRetryConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 最大重试次数（≤10，validate_graph 校验）。
    #[serde(default)]
    pub max_retries: u32,
}

/// null 容错反序列化（对齐 Dify `_coerce_none_failure_strategy`：
/// `failure: null` 按全默认处理）。
fn coerce_null<'de, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn default_true() -> bool {
    true
}

/// 逐输出失败策略（对齐 Dify `DeclaredOutputFailureStrategy`；缺省/null = 全默认）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct OutputFailureStrategy {
    #[serde(default, deserialize_with = "coerce_null")]
    pub retry: OutputRetryConfig,
    #[serde(default)]
    pub on_failure: OutputFailureAction,
    /// `on_failure = UseDefault` 时替换失败输出的值（validate_graph 校验必填）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
}

/// 节点结构化输出声明（对齐 Dify `DeclaredOutputConfig`，裁剪 file/array_item/
/// children/check 复杂度，仅顶层声明；LLM 与 Agent 节点共用）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct DeclaredOutputDef {
    /// 输出名（JSON-schema 友好标识，`validate_graph` 校验唯一性与合法性）。
    pub name: String,
    /// 输出类型。
    #[serde(rename = "type")]
    pub out_type: OutputVarType,
    /// 输出说明（注入工具 schema description / prompt 指令）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 是否必填（缺省 true，对齐 Dify）。
    #[serde(default = "default_true")]
    pub required: bool,
    /// 失败策略（缺省 = stop）。
    #[serde(default, deserialize_with = "coerce_null")]
    pub failure: OutputFailureStrategy,
}

impl DeclaredOutputDef {
    /// 输出名合法性：`^[A-Za-z_][A-Za-z0-9_]*$`（JSON-schema 友好标识，
    /// 对齐 Dify `_OUTPUT_NAME_PATTERN`，免 regex 依赖手写实现）。
    pub fn is_valid_name(name: &str) -> bool {
        let mut chars = name.chars();
        match chars.next() {
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
            _ => return false,
        }
        chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct AgentNodeConfig {
    pub agent_id: Option<String>,
    pub model_id: Option<String>,
    pub prompt: Option<String>,
    /// 系统提示词（对齐 Dify LLM 节点 role=system 的 prompt_template 项）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// 显式变量选择器（对齐 Dify `VariableSelector { variable, value_selector }`）：
    /// 运行时从变量池按 `value_selector`（[node_id, var, ...attr]）取值，
    /// 以 `{{variable}}` 命名占位符注入 prompt 模板。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<AgentVariableSelector>>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<i32>,
    /// 内置工具白名单：`None` = 默认面（全量减编排域高危工具），`Some(list)` =
    /// 仅白名单内工具（对齐 Agent 节点 `tools` 端口，StringList）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// MCP server 列表（经 NodeLlmRequest → OrchestrationTurnRequest 消费：
    /// 注册表收敛为仅列出 server 的 `mcp__<server>__*` 工具）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_mapping: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_search: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kb_ids: Option<Vec<String>>,
    /// 声明式结构化输出（对齐 Dify agent_v2 `declared_outputs`）：非空时最终
    /// 输出工具的参数 schema 由声明生成，结果逐输出 type_check 后走失败编排。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_outputs: Option<Vec<DeclaredOutputDef>>,
}

/// Start 输入变量类型（本阶段仅 text/image，对齐 Dify text-input/file）。
///
/// Dify 完整输入类型为 `InputVarType` 14 类（`web/app/components/workflow/
/// types.ts` L206-221）；本阶段刻意收窄为文本与图像两类，`paragraph` 与
/// `text-input` 仅前端控件差异可归并，其余类型待真实需求出现后按此枚举扩展。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StartVarType {
    /// 文本变量：经 `{{#start.var#}}` 模板引用消费。
    Text,
    /// 图像变量：本地路径（或路径数组），系统级收集注入多模态输入。
    Image,
}

/// 入参注入目标（发布时自动提取的输入节点参数专用；Start 显式变量无此字段）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum VarTarget {
    /// 写目标节点的 config 字段（invoke 时覆盖式注入；text_input 的
    /// content、file/image 的 file_path）。
    Config { node_id: String, field: String },
}

/// Start 节点输入变量声明（对齐 Dify Start 节点 variables）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct StartVariableDef {
    /// 变量名（模板引用名，同 Dify variable）。
    pub name: String,
    /// 展示名。
    #[serde(default)]
    pub label: String,
    /// 变量类型（text / image）。
    pub var_type: StartVarType,
    /// 是否必填（运行时缺失即 Start 节点失败）。
    #[serde(default)]
    pub required: bool,
    /// 变量说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 注入目标：None = Start 显式变量（经 start_inputs 注入）；Some =
    /// 发布时自动提取的输入节点参数（invoke 时直写目标节点 config，
    /// 快照图随 run 目录落盘，journal 重放天然一致）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<VarTarget>,
}

/// Start 节点配置。
///
/// `content` 等价于隐式文本变量 `content`（会话创建骨架与
/// `{{#start.content#}}` 引用的现行语义；有 `variables` 时作为首个
/// 非空文本变量缺失时的兜底）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct StartNodeConfig {
    /// 主文本输入（有 variables 时仍作为 content 端口输出兜底）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// 输入变量声明（text / image）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<StartVariableDef>>,
}

/// End 节点输出变量声明（对齐 Dify `EndNodeData.outputs: list[VariableSelector]`）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct EndOutputDef {
    /// 输出变量名（run 终态 structured 输出的键，须匹配
    /// `^[A-Za-z_][A-Za-z0-9_]*$` 且节点内唯一）。
    pub name: String,
    /// 变量池取值路径 `[node_id, var, ...attr]`（同 AgentVariableSelector）。
    pub value_selector: Vec<String>,
    /// 输出说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// End 节点配置：声明 run 终态输出变量（空/缺省 = 从入边上游自动派生
/// 结构化输出；无上游连线时维持原终点语义）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct EndNodeConfig {
    /// 输出变量声明（对齐 Dify End outputs）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs: Option<Vec<EndOutputDef>>,
}

/// 变量赋值节点配置（对齐 Dify variable-assigner 的直线简化）：value 可为
/// 常量或 `{{#node.var#}}` 模板引用；声明 write_to 时把键值写回会话变量
/// （conversation 命名空间，跨 run 存续）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct AssignNodeConfig {
    /// 写回的会话变量名（None = 仅直通输出，不写回；须匹配
    /// `^[A-Za-z_][A-Za-z0-9_]*$`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_to: Option<String>,
    /// 赋值内容（None = Null）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// Agent 显式变量选择器（对齐 Dify `VariableSelector`）：`variable` 为模板内
/// 命名占位符，`value_selector` 为变量池取值路径 `[node_id, var, ...attr]`。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AgentVariableSelector {
    pub variable: String,
    pub value_selector: Vec<String>,
}

/// LLM 节点配置（对齐 Dify LlmNode：Prompt 模板 + 单轮模型调用，无工具）。
///
/// 与 Agent 节点（Agent Loop：工具循环/绑定智能体）区分；配置项与 Dify LLM
/// 节点对齐：prompt 模板（支持 `{{#node.var#}}` 与显式变量选择器）、system
/// 提示词、模型与采样参数——均在节点属性面板内嵌配置，无连线选择器。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct LlmNodeConfig {
    pub model_id: Option<String>,
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Vec<AgentVariableSelector>>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<i32>,
    /// 结构化输出声明（对齐 Dify LLMStructuredOutput/json_schema）：非空时
    /// prompt 追加 JSON 输出指令，解析后逐输出 type_check，输出增 structured。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Vec<DeclaredOutputDef>>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct KnowledgeBaseNodeConfig {
    pub kb_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct TextNodeConfig {
    pub content: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct FileNodeConfig {
    pub file_path: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct ImageNodeConfig {
    pub file_path: Option<String>,
}

/// 创作生成家族节点配置（12 节点共用；字段按任务域选用，未用字段忽略）。
///
/// 文件类输入（image_path/audio_path/video_path）不走 config——由上游连线
/// 提供；error_policy/retry_config 等节点级策略键位于 config 顶层，与本
/// struct 字段无冲突。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct CreativeNodeConfig {
    /// 创作供应商 id（空 = 任务类型默认配置）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 生成模型名（空 = 任务类型默认配置 / 供应商默认；text_process 为
    /// 编排 LLM 模型，空 = 编排默认模型）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 提示词/待处理文本（支持 `{{#node.var#}}` 变量引用；模板渲染优先于连线输入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// 宽高比/分辨率（"1:1"/"16:9"/"720P"…，图像/视频类）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<String>,
    /// 宽度（像素，图像类）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// 高度（像素，图像类）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// 时长（秒，视频/音乐类）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
    /// 音色（TTS；经 CreativeParams.camera_control 通道传递，对齐创作工具层）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    /// 文本处理操作（summarize/translate/rewrite/expand/compress/format）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
}

/// ComfyUI 工作流节点配置。
///
/// workflow 必选（连线可覆盖）；prompt/seed/width/height 与具名 params 均可
/// 选，未提供项保持工作流文件原值。params 与标准注入通道共用请求体形态
/// （优先级高于标准注入、低于显式 overrides，见 `ava_comfy::RunRequest`）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct ComfyNodeConfig {
    /// 工作流名（comfy 工作流库）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// 正向提示词（支持 `{{#node.var#}}` 变量引用；模板渲染优先于连线输入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// 种子。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// latent 宽度（与 height 须同时提供）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// latent 高度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// 具名参数覆盖（参数目录名 → 值；节点表单兜底注入通道）。
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
}

/// 条件算子（对齐 Dify `ComparisonOperator` 常用子集，纯 Rust 求值零 LLM）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CondOp {
    /// 包含（子串）。
    Contains,
    /// 不包含。
    NotContains,
    /// 前缀匹配。
    StartsWith,
    /// 后缀匹配。
    EndsWith,
    /// 相等（数值宽松：`"1" == 1`、`"true" == true`，其余按值全等）。
    Equals,
    /// 不等（Equals 取反）。
    NotEquals,
    /// 为空（Null/空串/空数组/空对象）。
    IsEmpty,
    /// 非空。
    IsNotEmpty,
    /// 大于（两侧按数值比较，文本右值宽容解析）。
    Gt,
    /// 小于。
    Lt,
    /// 大于等于。
    Gte,
    /// 小于等于。
    Lte,
}

/// 组内条件汇聚逻辑（对齐 Dify if-else 条件组 `logical_operator`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupLogic {
    /// 全部命中。
    #[default]
    And,
    /// 任一命中。
    Or,
}

/// 单条条件：左值取变量池引用（`node.var.attr` 点号路径，未解析到视作 Null），
/// 右值为常量（IsEmpty/IsNotEmpty 忽略）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterCond {
    pub left_ref: String,
    pub operator: CondOp,
    #[serde(default)]
    pub right_value: Value,
}

/// 条件组：组内条件按 logic 汇聚（空组恒 false，避免无条件分支被静默命中）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RouterGroup {
    #[serde(default)]
    pub logic: GroupLogic,
    #[serde(default)]
    pub conditions: Vec<RouterCond>,
}

/// 分支（if/elif 链一环）：`id` 即出边端口名（画布连线 sourceHandle 一一对应）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterBranch {
    pub id: String,
    /// 显示名（如「付费用户」）。
    #[serde(default)]
    pub name: String,
    pub group: RouterGroup,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct RouterNodeConfig {
    /// 分支链：按序求值，首个命中分支的端口激活；全不中走 ELSE（对齐 Dify
    /// if/elif/else）。
    #[serde(default)]
    pub branches: Vec<RouterBranch>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SemanticBranch {
    pub id: String,
    /// 意图描述（如「涉及请假」）。
    pub intent: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct SemanticRouterConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// 路由判断逻辑描述。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub branches: Vec<SemanticBranch>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct LoopNodeConfig {
    pub max_retries: i32,
    /// 通过审核/退出循环的条件描述（LLM 判定 next/back）。
    #[serde(default)]
    pub condition: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct JoinNodeConfig {
    #[serde(default)]
    pub strategy: JoinStrategy,
}

/// 变量聚合节点配置（对齐 Dify variable-assigner `variables: ValueSelector[]`，
/// plan 命名 sources）：每项为变量池取值路径 `[node_id, var, ...attr]`，执行按
/// 数组顺序取首个非 Null 值（未执行的分支节点不在池中，天然跳过）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct AggregatorNodeConfig {
    #[serde(default)]
    pub sources: Vec<Vec<String>>,
}

/// HITL 表单字段类型（对齐 Dify `FormInputType`，第一版裁剪 file/file-list）。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HumanFieldType {
    /// 多行文本。
    Paragraph,
    /// 单选下拉（options 枚举）。
    Select,
}

/// HITL 表单字段定义（对齐 Dify human_input variable）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct HumanField {
    /// 字段键（提交 values 的 key，输出 `{fields: values}` 后供模板引用）。
    pub key: String,
    /// 显示名。
    pub label: String,
    /// 字段类型。
    pub field_type: HumanFieldType,
    /// Select 类型的候选值（Paragraph 忽略）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// 是否必填（提交端点校验）。
    #[serde(default)]
    pub required: bool,
    /// 默认值（可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

/// 人工输入节点配置（对齐 Dify human_input）：prompt 支持模板引用；超时/
/// 多接收人第一版不做（手动停止兜底）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct HumanInputConfig {
    /// 暂停时展示给用户的提示文本（支持 `{{#node.var#}}` 模板引用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// 表单字段定义。
    #[serde(default)]
    pub fields: Vec<HumanField>,
}

/// 迭代节点每轮错误处理模式（对齐 Dify `ErrorHandleMode`）。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum IterationErrorMode {
    /// 任一轮失败即整节点失败（默认；触发迭代节点的 on_error 路由）。
    #[default]
    Terminated,
    /// 失败轮输出占位 Null 继续执行（结果数组保留槽位）。
    ContinueOnError,
    /// 失败轮从结果数组中剔除（数组短于输入）。
    RemoveAbnormalOutput,
}

/// 迭代容器节点配置（对齐 Dify ITERATION `iterator_selector`/`output_selector`/
/// `is_parallel`/`error_handle_mode`/`flatten_output`）。路径均为变量池点号
/// 路径（`node.var.attr`，不带花括号）：iterator 在主池解析；output 在每轮
/// 子图池解析（可引用容器子节点输出）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct IterationNodeConfig {
    /// 迭代输入数组来源路径（如 `start.items`）；缺省/非数组按节点失败处理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterator_path: Option<String>,
    /// 每轮输出取值路径（如容器内 `agent_1.text`）；缺省取 Null 占位。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_selector: Option<String>,
    /// 并行模式（默认顺序逐轮）。
    #[serde(default)]
    pub is_parallel: bool,
    /// 并行上限（1..=100，默认 10，对齐 Dify parallel_nums）。
    #[serde(default = "default_parallel_nums")]
    pub parallel_nums: u32,
    /// 每轮错误处理模式（默认 terminated）。
    #[serde(default)]
    pub error_handle_mode: IterationErrorMode,
    /// 每轮输出为数组时拍平一层（默认 true，对齐 Dify flatten_output）。
    #[serde(default = "default_true")]
    pub flatten_output: bool,
}

fn default_parallel_nums() -> u32 {
    10
}

/// HTTP 节点配置：`{{input.field}}` 模板变量引用上游输出。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct HttpNodeConfig {
    pub url: Option<String>,
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Error 节点配置：执行时主动抛错，触发 on_error 路由。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct ErrorNodeConfig {
    pub message: Option<String>,
}

/// 节点级错误策略（对齐 Dify `ErrorHandleTypeEnum`）。
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorStrategy {
    /// 无策略：失败按旧逻辑上抛（有 `__on_error__` 边则走错误分支）。
    #[default]
    None,
    /// 失败走 `fail-branch` 出边（无该边则上抛）。
    FailBranch,
    /// 失败输出默认值继续执行（与 fail-branch 互斥，优先级更高）。
    DefaultValue,
}

/// 重试配置（对齐 Dify `WorkflowRetryConfig`）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct RetryConfig {
    #[serde(default)]
    pub retry_enabled: bool,
    /// 最大重试次数（不含首次执行）。
    #[serde(default)]
    pub max_retries: i32,
    /// 重试间隔毫秒。
    #[serde(default)]
    pub retry_interval: u64,
}

/// 默认值条目（对齐 Dify `DefaultValueForm { key, type, value }`）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DefaultValueEntry {
    pub key: String,
    /// 变量类型标注（string/number/object/…，仅描述性）。
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub var_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

/// 节点级错误策略包（对齐 Dify BaseNodeData 的
/// `error_strategy`/`default_value`/`retry_config`）：从节点 config 顶层字段
/// 解析（缺字段 = 不重试 + none 策略）。
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct ErrorPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_strategy: Option<ErrorStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Vec<DefaultValueEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_config: Option<RetryConfig>,
}

impl ErrorPolicy {
    /// 重试次数上限（clamp 防误配打满）。
    pub fn max_attempts(&self) -> usize {
        match &self.retry_config {
            Some(rc) if rc.retry_enabled => 1 + rc.max_retries.clamp(0, 10).max(0) as usize,
            _ => 1,
        }
    }

    /// 重试间隔毫秒（上限 60s 防误配阻塞执行线程）。
    pub fn retry_interval(&self) -> std::time::Duration {
        std::time::Duration::from_millis(
            self.retry_config
                .as_ref()
                .map(|rc| rc.retry_interval.min(60_000))
                .unwrap_or(0),
        )
    }

    /// default-value 策略的输出对象：`{key: value}`（value 缺省空串）。
    pub fn default_output(&self) -> Value {
        Value::Object(
            self.default_value
                .iter()
                .flatten()
                .map(|e| {
                    (
                        e.key.clone(),
                        e.value.clone().unwrap_or(Value::String(String::new())),
                    )
                })
                .collect(),
        )
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum JoinStrategy {
    /// 等待全部上游完成（P0 入度归零语义）。
    #[default]
    WaitAll,
    /// 任一直连上游完成即激活（首个到达生效，后续到达的分支被吸收不再重跑）。
    WaitAny,
}

/// 会话摘要（列表视图 DTO）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SessionSummary {
    pub id: String,
    pub name: String,
    /// 编排用途描述（可选；工具发现/前端列表展示用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub status: SessionStatus,
    pub node_count: usize,
    pub edge_count: usize,
    pub created_at: String,
    pub updated_at: String,
    pub agent_node_count: usize,
    #[serde(default)]
    pub total_usage: UsageStats,
    /// 发布信息（None = 未发布；列表徽标用）。
    #[serde(default)]
    pub publish: Option<PublishInfo>,
}

impl From<&OrchestrationSession> for SessionSummary {
    fn from(s: &OrchestrationSession) -> Self {
        Self {
            id: s.id.clone(),
            name: s.name.clone(),
            description: s.description.clone(),
            status: s.status.clone(),
            node_count: s.graph.nodes.len(),
            edge_count: s.graph.edges.len(),
            created_at: s.created_at.clone(),
            updated_at: s.updated_at.clone(),
            agent_node_count: s
                .graph
                .nodes
                .iter()
                .filter(|n| n.node_type == NodeType::Agent)
                .count(),
            total_usage: s.total_usage.clone(),
            publish: s.publish.clone(),
        }
    }
}

/// 编排模块对前端推送的事件（WS）：
/// - `session`：会话全量推送（**定义态** + 会话级状态；连接建立 / run 起止）
/// - `run_state`：运行态全量同步（连接建立 / run 起止）
/// - `node_status`：节点状态增量（node_id 打补丁，消除整图重建）
/// - `node_result`：节点输出增量
/// - `node_delta`：Agent 节点流式文本增量（节点卡实时预览；journal 同步落盘供回放）
/// - `node_tool_call`：Agent 节点工具调用实时事件（回放与状态展示）
/// - `progress`：图级进度（start/progress/end）
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrchestrationEvent {
    Session {
        session: OrchestrationSession,
    },
    RunState {
        run: RunState,
    },
    NodeStatus {
        node_id: String,
        status: NodeStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    NodeResult {
        node_id: String,
        result: Value,
    },
    NodeDelta {
        node_id: String,
        seq: u64,
        delta: String,
    },
    NodeToolCall {
        node_id: String,
        ts: String,
        tool: String,
        /// started / finished
        phase: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },
    Progress {
        progress: GraphProgress,
    },
    /// HITL：human_input 节点等待用户提交（前端据此弹出内联表单卡片；
    /// prompt/fields 与 journal 事件一致）。
    HumanInputRequested {
        run_id: String,
        node_id: String,
        prompt: String,
        fields: Vec<HumanField>,
    },
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
