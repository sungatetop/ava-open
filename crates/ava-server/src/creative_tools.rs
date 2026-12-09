//! 创作 Agent 工具：将创作能力暴露为引擎可调用的原生 [`AgentTool`]。
//!
//! 覆盖全部 `CreativeTaskType`（文生图 / 图生图 / 图编辑 / 文生视频 / 图生视频 /
//! 参考图生视频 / 视频编辑 / 语音克隆 / 语音合成 / 音乐生成 / 人物驱动动画 /
//! 表情驱动动画 / 语音识别 / 文图视频转视频），通过 `CreativeManager` 提交任务并
//! 轮询等待结果，返回本地文件路径。轮询循环周期性检查取消令牌（长任务，最长约
//! 5 分钟）。
//!
//! 生成资产保存目录：
//! - 若通过 [`CreativeTools::tools_for_workspace`] 构造（会话级绑定），结果保存在
//!   `<workspace>/assets/generated`；
//! - 若通过 [`CreativeTools::tools`] 构造（全局），使用 CreativeManager 启动时的
//!   默认目录（仅用于 ACP 等会话无关场景）。

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ava_creative::{CreativeManager, CreativeParams, CreativeStatus, CreativeTaskType};
use ava_harness::tool::{AgentTool, AgentToolResult, ToolFailure, ToolProgressFn};
use ava_harness::tools::ToolMetadata;
use ava_providers::types::{ContentBlock, ToolCall, ToolDefinition};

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

/// 创作工具集（绑定 CreativeManager，执行时实时读取任务默认配置）。
pub struct CreativeTools {
    manager: Arc<CreativeManager>,
}

impl CreativeTools {
    pub fn new(manager: Arc<CreativeManager>) -> Self {
        Self { manager }
    }

    /// 生成全局创作工具列表（使用 CreativeManager 的默认 assets_dir，用于 ACP 等场景）。
    pub fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.build_tools(None)
    }

    /// 生成绑定到指定工作空间的创作工具列表：结果保存到 `<workspace>/assets/generated`。
    ///
    /// 用于会话级注册表构建：不同工作空间的会话，其创作生成结果落到各自工作空间下。
    pub fn tools_for_workspace(&self, workspace_path: PathBuf) -> Vec<Arc<dyn AgentTool>> {
        self.build_tools(Some(workspace_path))
    }

    fn build_tools(&self, workspace_path: Option<PathBuf>) -> Vec<Arc<dyn AgentTool>> {
        ALL_TASKS
            .iter()
            .map(|spec| {
                Arc::new(CreativeGenTool {
                    manager: Arc::clone(&self.manager),
                    spec,
                    workspace_path: workspace_path.clone(),
                }) as Arc<dyn AgentTool>
            })
            .collect()
    }
}

/// 单个创作任务的规格（工具名 / 描述 / 参数 schema / 任务类型 / 输入输出类型）。
struct TaskSpec {
    name: &'static str,
    description: &'static str,
    task_type: CreativeTaskType,
    /// 必需参数名。
    required: &'static [&'static str],
    /// 额外参数 schema 字段（name -> (type, description)）。
    extra_fields: &'static [(&'static str, &'static str, &'static str)],
}

const IMAGE_FIELD: (&str, &str, &str) = (
    "image_path",
    "string",
    "输入图片的本地路径 / URL / data URL",
);
const AUDIO_FIELD: (&str, &str, &str) = ("audio_path", "string", "输入音频的本地路径 / URL");
const VIDEO_FIELD: (&str, &str, &str) = ("video_path", "string", "输入视频的本地路径 / URL");
const RATIO_FIELD: (&str, &str, &str) = (
    "aspect_ratio",
    "string",
    "宽高比/分辨率，如 1:1 / 16:9 / 9:16 / 1080P / 720P",
);
const WIDTH_FIELD: (&str, &str, &str) = ("width", "integer", "宽度（像素）");
const HEIGHT_FIELD: (&str, &str, &str) = ("height", "integer", "高度（像素）");
const DURATION_FIELD: (&str, &str, &str) = ("duration", "integer", "视频时长（秒）");
const VOICE_FIELD: (&str, &str, &str) = ("voice", "string", "音色（TTS 用，缺省用供应商默认）");

/// 全部创作任务规格表。
static ALL_TASKS: &[TaskSpec] = &[
    TaskSpec {
        name: "TextToImage",
        description: "根据文本提示词生成图片（文生图），返回图片本地路径。",
        task_type: CreativeTaskType::TextToImage,
        required: &["prompt"],
        extra_fields: &[RATIO_FIELD, WIDTH_FIELD, HEIGHT_FIELD],
    },
    TaskSpec {
        name: "ImageToImage",
        description: "根据文本提示词与输入图片生成新图片（图生图），返回图片本地路径。",
        task_type: CreativeTaskType::TextImageToImage,
        required: &["prompt", "image_path"],
        extra_fields: &[IMAGE_FIELD, RATIO_FIELD, WIDTH_FIELD, HEIGHT_FIELD],
    },
    TaskSpec {
        name: "ImageEdit",
        description: "按文本指令编辑输入图片（图像编辑），返回编辑后的图片本地路径。",
        task_type: CreativeTaskType::ImageEdit,
        required: &["prompt", "image_path"],
        extra_fields: &[IMAGE_FIELD, RATIO_FIELD, WIDTH_FIELD, HEIGHT_FIELD],
    },
    TaskSpec {
        name: "TextToVideo",
        description: "根据文本提示词生成视频（文生视频），返回视频本地路径。",
        task_type: CreativeTaskType::TextToVideo,
        required: &["prompt"],
        extra_fields: &[DURATION_FIELD, RATIO_FIELD],
    },
    TaskSpec {
        name: "ImageToVideo",
        description: "根据文本提示词与首帧图片生成视频（图生视频），返回视频本地路径。",
        task_type: CreativeTaskType::TextImageToVideo,
        required: &["prompt", "image_path"],
        extra_fields: &[IMAGE_FIELD, DURATION_FIELD, RATIO_FIELD],
    },
    TaskSpec {
        name: "ReferenceToVideo",
        description: "根据参考图与文本生成视频（参考图生视频），返回视频本地路径。",
        task_type: CreativeTaskType::ReferenceToVideo,
        required: &["prompt", "image_path"],
        extra_fields: &[IMAGE_FIELD, DURATION_FIELD, RATIO_FIELD],
    },
    TaskSpec {
        name: "VideoEdit",
        description: "按文本指令编辑输入视频（视频编辑），返回编辑后的视频本地路径。",
        task_type: CreativeTaskType::VideoEdit,
        required: &["prompt", "video_path"],
        extra_fields: &[VIDEO_FIELD, DURATION_FIELD, RATIO_FIELD],
    },
    TaskSpec {
        name: "VoiceClone",
        description: "根据参考音频克隆音色（语音克隆），返回克隆音色结果。",
        task_type: CreativeTaskType::VoiceClone,
        required: &["audio_path"],
        extra_fields: &[AUDIO_FIELD],
    },
    TaskSpec {
        name: "TextToSpeech",
        description: "将文本合成为语音（语音合成 TTS），返回音频本地路径。",
        task_type: CreativeTaskType::TextToSpeech,
        required: &["prompt"],
        extra_fields: &[VOICE_FIELD],
    },
    TaskSpec {
        name: "MusicGeneration",
        description: "根据描述生成音乐（音乐生成），返回音频本地路径。",
        task_type: CreativeTaskType::MusicGeneration,
        required: &["prompt"],
        extra_fields: &[DURATION_FIELD],
    },
    TaskSpec {
        name: "SpeechToText",
        description: "将音频转写为文本（语音识别 ASR），返回转写文本。",
        task_type: CreativeTaskType::SpeechToText,
        required: &["audio_path"],
        extra_fields: &[AUDIO_FIELD],
    },
    TaskSpec {
        name: "VideoToVideo",
        description: "根据文本与输入图片/视频生成新视频（参考生视频），返回视频本地路径。",
        task_type: CreativeTaskType::ReferenceToVideo,
        required: &["prompt", "image_path"],
        extra_fields: &[IMAGE_FIELD, VIDEO_FIELD, DURATION_FIELD, RATIO_FIELD],
    },
];

/// 参数化创作工具：根据 `TaskSpec` 构造定义与执行。
struct CreativeGenTool {
    manager: Arc<CreativeManager>,
    spec: &'static TaskSpec,
    /// 绑定的工作空间根；`None` 表示使用 CreativeManager 的全局默认目录。
    workspace_path: Option<PathBuf>,
}

/// 从参数构造 `CreativeParams`。
fn build_params(args: &Value) -> CreativeParams {
    let get = |k: &str| args.get(k).and_then(|v| v.as_str()).map(String::from);
    let get_u = |k: &str| {
        args.get(k)
            .and_then(serde_json::Value::as_u64)
            .map(|v| v as u32)
    };
    CreativeParams {
        prompt: get("prompt").unwrap_or_default(),
        aspect_ratio: get("aspect_ratio"),
        width: get_u("width"),
        height: get_u("height"),
        model: get("model"),
        duration: get_u("duration"),
        camera_control: get("voice"),
        image_path: get("image_path"),
        audio_path: get("audio_path"),
        video_path: get("video_path"),
        operation: get("operation"),
        text: get("text"),
    }
}

impl AgentTool for CreativeGenTool {
    fn definition(&self) -> ToolDefinition {
        let mut properties = serde_json::Map::new();
        properties.insert(
            "prompt".into(),
            json!({"type": "string", "description": "内容描述或提示词"}),
        );
        properties.insert(
            "provider".into(),
            json!({"type": "string", "description": "创作供应商 id（缺省用已配置的第一个）"}),
        );
        properties.insert(
            "model".into(),
            json!({"type": "string", "description": "生成模型名（缺省用供应商默认）"}),
        );
        for (name, ty, desc) in self.spec.extra_fields {
            properties.insert(name.to_string(), json!({"type": ty, "description": desc}));
        }
        let required: Vec<String> = self
            .spec
            .required
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        ToolDefinition {
            name: self.spec.name.to_string(),
            description: Some(self.spec.description.to_string()),
            input_schema: json!({
                "type": "object",
                "properties": properties,
                "required": required,
            }),
        }
    }

    fn metadata(&self) -> ToolMetadata {
        // 创作工具视为白名单/信任工具：低风险、无需审批、可并行。
        ToolMetadata::low("creative")
    }

    fn execute(
        &self,
        call: &ToolCall,
        cancel: &CancellationToken,
        _update: ToolProgressFn,
    ) -> BoxFuture<'_, Result<AgentToolResult, ToolFailure>> {
        let arguments = call.arguments.clone();
        let manager = Arc::clone(&self.manager);
        let spec = self.spec;
        let workspace_path = self.workspace_path.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Ok(native_result(json!({ "cancelled": true })));
            }
            // 校验必需参数。
            for req in spec.required {
                if arguments.get(*req).is_none() {
                    return Err(ToolFailure::message(format!("{req} is required")));
                }
            }
            // 解析任务类型对应的默认配置 key（snake_case，如 TextToImage -> text_to_image）。
            let task_key = serde_json::to_string(&spec.task_type)
                .map(|s| s.trim_matches('"').to_string())
                .unwrap_or_default();
            let default_entry = manager.get_defaults().get(&task_key).cloned();

            // provider 优先取参数，否则取该任务类型的默认供应商，最后回退到第一个配置。
            let provider = arguments
                .get("provider")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| default_entry.as_ref().map(|e| e.provider.clone()))
                .or_else(|| manager.list_configs().first().map(|c| c.id.clone()))
                .ok_or_else(|| ToolFailure::message("no creative provider configured"))?;

            // model 优先取参数，否则取该任务类型的默认模型。
            let model = arguments
                .get("model")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| default_entry.as_ref().map(|e| e.model.clone()));

            let mut params = build_params(&arguments);
            if params.model.is_none() {
                params.model = model;
            }
            // 若该工具已绑定工作空间，指定保存到 <workspace>/assets/generated；
            // 否则留空，回退到 CreativeManager 全局默认目录。
            let assets_dir = workspace_path
                .as_ref()
                .map(|ws| ws.join("assets").join("generated"));
            let task_id = manager
                .submit_task_with_assets_dir(&provider, spec.task_type, params, assets_dir)
                .await
                .map_err(ToolFailure::message)?;
            let path = match wait_for_task(&manager, &task_id, &cancel).await {
                Ok(Some(path)) => path,
                Ok(None) => return Ok(native_result(json!({ "cancelled": true }))),
                Err(e) => return Err(ToolFailure::message(e)),
            };
            let key = if spec.task_type.is_audio() {
                "audio_path"
            } else if spec.task_type.is_video() {
                "video_path"
            } else {
                "image_path"
            };
            Ok(native_result(json!({ key: path })))
        })
    }
}

/// 等待任务完成；`Some(path)` 完成 / `None` 已取消。`Err` 为任务失败或轮询超时。
async fn wait_for_task(
    manager: &CreativeManager,
    task_id: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    // 最多轮询 100 次，每次 3 秒（约 5 分钟）；每轮检查取消令牌。
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let task = manager
            .get_task(task_id)
            .ok_or_else(|| format!("task {task_id} not found"))?;
        match task.status {
            CreativeStatus::Completed => {
                if let Some(path) = task.local_path {
                    return Ok(Some(path));
                }
                return task
                    .result_url
                    .map(Some)
                    .ok_or_else(|| "task completed but no result".to_string());
            }
            CreativeStatus::Failed { failed } => return Err(format!("task failed: {failed}")),
            _ => {}
        }
    }
    Err(format!("task {task_id} timed out"))
}

#[cfg(test)]
#[path = "creative_tools_tests.rs"]
mod tests;
