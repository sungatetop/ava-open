//! 创作（Creative）领域类型：任务类型、参数、状态、任务、创作模型。
//!
//! 按【创作模型引擎统一方案】设计：
//! - `CreativeTaskType` 枚举**迁回本模块**定义为创作域概念（不再从 ava-providers 引入）。
//! - 统一模型信息 `ModelEntry` / `ModelPrice` 定义在 `ava-providers`，本模块 re-export。
//! - `CreativeModelView` = 统一模型信息 + 任务处理能力集合（`entry.task_abilities`
//!   直接透传，不再由创作域二次派生）。
//! - 其他创作任务相关类型（CreativeParams / CreativeStatus / CreativeTask /
//!   CreativeProviderConfig …）仍在本模块，属于创作执行逻辑。

use ava_providers::capabilities::ModelKind;
use ava_providers::ModelEntry;
use serde::{Deserialize, Serialize};

/// 创作任务类型（输入输出能力描述）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreativeTaskType {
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
    /// 文本处理（摘要/翻译/重写/扩写/压缩/格式化，纯文本 LLM 操作）。
    TextProcess,
}

impl CreativeTaskType {
    /// 人类可读的中文描述（用于工具/UI 展示）。
    pub fn label(&self) -> &'static str {
        match self {
            Self::TextToImage => "文生图",
            Self::TextImageToImage => "图生图",
            Self::ImageEdit => "图像编辑",
            Self::TextToVideo => "文生视频",
            Self::TextImageToVideo => "图生视频",
            Self::ReferenceToVideo => "参考图生视频",
            Self::VideoEdit => "视频编辑",
            Self::VoiceClone => "语音克隆",
            Self::TextToSpeech => "语音合成",
            Self::MusicGeneration => "音乐生成",
            Self::SpeechToText => "语音识别",
            Self::TextProcess => "文本处理",
        }
    }

    /// 是否属于图像生成类。
    pub fn is_image(&self) -> bool {
        matches!(
            self,
            Self::TextToImage | Self::TextImageToImage | Self::ImageEdit
        )
    }

    /// 是否属于视频生成类。
    pub fn is_video(&self) -> bool {
        matches!(
            self,
            Self::TextToVideo
                | Self::TextImageToVideo
                | Self::ReferenceToVideo
                | Self::VideoEdit
        )
    }

    /// 是否属于音频生成类。
    pub fn is_audio(&self) -> bool {
        matches!(
            self,
            Self::VoiceClone | Self::TextToSpeech | Self::MusicGeneration | Self::SpeechToText
        )
    }

    /// 是否属于纯文本处理类（经 LLM 处理，不依赖第三方生成 provider）。
    pub fn is_text(&self) -> bool {
        matches!(self, Self::TextProcess)
    }

    /// 任务类型 → 所需模型大类（kind 兼容性校验 / UI 分类）。
    pub fn required_kind(&self) -> ModelKind {
        match self {
            Self::TextToImage | Self::TextImageToImage | Self::ImageEdit => {
                ModelKind::ImageGeneration
            }
            Self::TextToVideo
            | Self::TextImageToVideo
            | Self::ReferenceToVideo
            | Self::VideoEdit => ModelKind::VideoGeneration,
            Self::VoiceClone | Self::TextToSpeech | Self::MusicGeneration => ModelKind::Tts,
            Self::SpeechToText => ModelKind::Asr,
            Self::TextProcess => ModelKind::Chat,
        }
    }
}

/// 创作模型视图 = 统一模型信息 + 创作域任务能力（前端 API / DB 落库形状）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreativeModelView {
    #[serde(flatten)]
    pub entry: ModelEntry,
    /// 任务处理能力集合（snake_case 字符串），由 `entry.task_abilities` 直接透传，
    /// 不再由创作域二次派生。
    pub task_abilities: Vec<String>,
}

/// 单个任务类型的默认供应商与模型。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreativeDefaultEntry {
    pub provider: String,
    pub model: String,
}

/// 任务类型（snake_case 字符串）→ 默认供应商/模型 映射。
pub type CreativeDefaults = std::collections::HashMap<String, CreativeDefaultEntry>;

/// 创作任务统一参数。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreativeParams {
    /// 提示词。
    pub prompt: String,
    /// 宽高比（"1:1" / "16:9" / "9:16" / "720P" / "1080P" 等，按供应商约定）。
    pub aspect_ratio: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// 模型名（缺省用供应商默认）。
    pub model: Option<String>,
    /// 视频时长（秒）。
    pub duration: Option<u32>,
    /// 相机控制参数（视频）。
    pub camera_control: Option<String>,
    /// 输入图片路径 / data URL / URL（图生图/图生视频/驱动动画等）。
    pub image_path: Option<String>,
    /// 输入音频路径 / URL（TTS 驱动、ASR 等）。
    pub audio_path: Option<String>,
    /// 输入视频路径 / URL（视频编辑/转视频）。
    pub video_path: Option<String>,
    /// 文本处理操作（summarize/translate/rewrite/expand/compress/format 等）。
    pub operation: Option<String>,
    /// 待处理文本。
    pub text: Option<String>,
}

/// 创作任务状态。
///
/// 使用 `#[serde(tag = "status")]` 内部标签，各变体序列化为
/// `{ "status": "...", ... }`。注意：内部标签要求变体为结构体/映射，
/// 因此失败信息用结构体变体 `Failed { failed }` 承载（newtype 字符串变体
/// 无法被 serde 内部标签正确序列化）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CreativeStatus {
    Pending,
    Running,
    Completed,
    Failed {
        failed: String,
    },
}

/// 创作任务（含轮询结果）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreativeTask {
    pub id: String,
    pub provider: String,
    pub model: String,
    pub task_type: CreativeTaskType,
    pub status: CreativeStatus,
    pub progress: f32,
    pub result_url: Option<String>,
    pub result_text: Option<String>,
    /// 下载到本地的绝对路径（完成后）。
    pub local_path: Option<String>,
    pub prompt: String,
}

/// 创作供应商配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreativeProviderConfig {
    pub id: String,
    pub name: String,
    pub provider_type: String,
    pub base_url: String,
    pub api_key: String,
    pub enabled: bool,
}
