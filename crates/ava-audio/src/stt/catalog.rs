//! 内置本地模型目录（design §4.4）。
//!
//! `bytes` / `sha256` 对照 HuggingFace 仓库元数据锁定：`sensevoice-small` 于
//! 2026-10-09 对照 LFS pointer 并与 dsh voice-input `assets.json` 交叉核对
//! （`tokens.txt` 非 LFS，独立下载计算 SHA256 校验）。未锁定校验值的模型不允许
//! 进入目录（防止下载损坏产物无法校验）。

/// ModelScope 魔搭下载源（下载降级首位：国内直连实测 ~16.5 MB/s，最稳）。
pub const MODELSCOPE_BASE_URL: &str = "https://modelscope.cn/models";
/// HuggingFace 官方下载源。
pub const HF_BASE_URL: &str = "https://huggingface.co";
/// HuggingFace 国内镜像（通用路径代理，路径与官方一致）。
pub const HF_MIRROR_BASE_URL: &str = "https://hf-mirror.com";

/// 一个下载源：`base_url` + 仓库内 `resolve` 路径前缀。同一文件可声明多个源
/// （镜像仓库路径可能与官方不同，如 ModelScope 为独立重打包仓库），按声明序降级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSource {
    /// 下载源根地址（如 `https://huggingface.co`）。
    pub base_url: &'static str,
    /// 该源下文件所在的仓库 `resolve` 路径前缀。
    pub repo_path: &'static str,
}

impl ModelSource {
    /// 该源下某文件的完整下载 URL：`{base_url}/{repo_path}/{file}`。
    pub fn download_url(&self, file: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        format!("{base}/{}/{file}", self.repo_path)
    }
}

/// 模型语言能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelLanguages {
    /// 多语言（支持自动检测）。
    Multilingual,
    /// 仅英语。
    English,
}

/// 一个可下载的本地模型文件（多下载源声明，bytes/sha256 对照仓库元数据锁定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    /// 仓库内文件名，如 `ggml-base.bin`。
    pub file: &'static str,
    /// 下载源列表（按降级优先级排列；各源仓库路径可能不同）。
    pub sources: &'static [ModelSource],
    /// 文件精确字节数（下载完整性第一道校验）。
    pub bytes: u64,
    /// SHA256（hex，小写），安装前强制校验。
    pub sha256: &'static str,
}

/// 本地模型种类（决定 server 侧分派的转写适配器）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalModelKind {
    /// SenseVoiceSmall（sherpa-onnx INT8），中文听写推荐档（中/粤/英/日/韩）。
    SenseVoice,
}

/// 一个可下载的本地模型条目（由一个或多个文件组成）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalModelEntry {
    /// 稳定 id（设置存储与端点路由使用），如 `sensevoice-small`。
    pub id: &'static str,
    /// 模型种类（决定 server 侧分派的转写适配器）。
    pub kind: LocalModelKind,
    /// 组成该模型的文件（SenseVoice 为权重 + 词表 + VAD 三文件）。
    pub files: &'static [ModelFile],
    pub languages: ModelLanguages,
    /// 设置页展示用的简述。
    pub description: &'static str,
}

impl LocalModelEntry {
    /// 全部文件总体积（下载进度总量与设置页展示的聚合口径）。
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.bytes).sum()
    }
}

/// SenseVoiceSmall ONNX 文件的下载源（ModelScope 重打包仓库与 HF 官方仓库文件
/// 字节级一致，2026-11-24 实测核对：tokens.txt SHA256 下载验证、权重字节数一致、
/// VAD SHA256 与仓库元数据一致）。
const SENSEVOICE_SOURCES: &[ModelSource] = &[
    // ModelScope（首位：国内直连最快）。
    ModelSource {
        base_url: MODELSCOPE_BASE_URL,
        repo_path: "pengzhendong/sherpa-onnx-sense-voice-zh-en-ja-ko-yue/resolve/master",
    },
    // HF 官方。
    ModelSource {
        base_url: HF_BASE_URL,
        repo_path: "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main",
    },
    // HF 国内镜像（路径同官方）。
    ModelSource {
        base_url: HF_MIRROR_BASE_URL,
        repo_path: "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main",
    },
];

/// Silero VAD 文件的下载源（ModelScope 取 `pengzhendong/silero-vad` 的 v4 子目录，
/// 对齐 HF 官方 `csukuangfj/vad` 的同一文件）。
const SILERO_VAD_SOURCES: &[ModelSource] = &[
    ModelSource {
        base_url: MODELSCOPE_BASE_URL,
        repo_path: "pengzhendong/silero-vad/resolve/master/v4",
    },
    ModelSource {
        base_url: HF_BASE_URL,
        repo_path: "csukuangfj/vad/resolve/main",
    },
    ModelSource {
        base_url: HF_MIRROR_BASE_URL,
        repo_path: "csukuangfj/vad/resolve/main",
    },
];

/// 内置模型目录（总体积升序）。
pub const CATALOG: &[LocalModelEntry] = &[
    LocalModelEntry {
        id: "sensevoice-small",
        kind: LocalModelKind::SenseVoice,
        files: &[
            ModelFile {
                file: "model.int8.onnx",
                sources: SENSEVOICE_SOURCES,
                bytes: 239_233_841,
                sha256: "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51",
            },
            ModelFile {
                file: "tokens.txt",
                sources: SENSEVOICE_SOURCES,
                bytes: 315_894,
                sha256: "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc",
            },
            ModelFile {
                file: "silero_vad.onnx",
                sources: SILERO_VAD_SOURCES,
                bytes: 1_807_522,
                sha256: "a35ebf52fd3ce5f1469b2a36158dba761bc47b973ea3382b3186ca15b1f5af28",
            },
        ],
        languages: ModelLanguages::Multilingual,
        description: "中文听写推荐（中/粤/英/日/韩 · ITN 内置）",
    },
];

/// 按 id 查找目录条目。
pub fn find(model_id: &str) -> Option<&'static LocalModelEntry> {
    CATALOG.iter().find(|entry| entry.id == model_id)
}

/// 设置存储的默认本地模型 id（design §4.4：中文听写推荐档）。
pub const DEFAULT_MODEL_ID: &str = "sensevoice-small";

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
