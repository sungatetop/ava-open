// STT（语音输入）领域类型。
// 镜像 ava-server `stt.rs` 的设置契约与 /v1/stt/* 端点响应形态（见
// docs/ava-audio/design/ava-stt-design.md §5/§6.1）。

/** 转写模式：供应商接口 / 本地模型（SenseVoice）。 */
export type SttMode = "provider" | "local";

/** 能力档位：整段转写（听写）/ 实时对话。 */
export type SttCapability = "transcribe" | "realtime";

/** 云端适配器协议：auto 按供应商名映射（dashscope → DashChat，其余 → Transcriptions）。 */
export type SttProtocol = "auto" | "transcriptions" | "dash_chat";

/** 本地模型转写配置。 */
export interface SttLocalConfig {
  /** 内置模型目录 id（如 sensevoice-small）。 */
  model_id: string;
  /** 语言（BCP-47 或 auto 自动检测）。 */
  language: string;
}

/** 供应商转写配置（密钥不落盘，存 ava-server secrets.json）。 */
export interface SttProviderConfig {
  /** 供应商名（providers 注册表 key）。 */
  provider: string;
  protocol: SttProtocol;
  /** 转写模型名（如 qwen3-asr-flash）。 */
  model: string;
  language: string;
  /** 热词 / 上下文偏置（可选）。 */
  hotwords: string;
}

/** 实时通道适配器协议：auto 按供应商名映射（dashscope → DashScope 原生 inference，其余 → OpenAI realtime）。 */
export type SttRealtimeProtocol = "auto" | "openai_realtime" | "dash_inference";

/** 实时对话配置（密钥不落盘，存 ava-server secrets.json）。 */
export interface SttRealtimeConfig {
  enabled: boolean;
  provider: string;
  protocol: SttRealtimeProtocol;
  model: string;
}

/** STT 模块设置（<AVA_HOME>/stt-settings.json）。 */
export interface SttSettings {
  /** 模块总开关：仅前端能力门控（未启用时隐藏语音入口）。 */
  enabled: boolean;
  mode: SttMode;
  capability: SttCapability;
  local: SttLocalConfig;
  provider: SttProviderConfig;
  realtime: SttRealtimeConfig;
}

/** 本地模型安装状态。 */
export type SttModelState = "not_installed" | "downloading" | "installed";

/** 模型状态快照。 */
export interface SttModelStatus {
  state: SttModelState;
  downloaded_bytes?: number;
  total_bytes?: number;
  verified?: boolean;
}

/** 本地模型种类（决定 server 侧分派的转写适配器）。 */
export type SttModelKind = "sense_voice";

/** 模型组成文件（bytes/sha256 由 server 目录锁定）。 */
export interface SttModelFile {
  /** 文件名（模型安装目录内）。 */
  file: string;
  /** 精确字节数（下载完整性第一道校验）。 */
  bytes: number;
  /** SHA256（hex，小写），安装前强制校验。 */
  sha256: string;
}

/** 内置模型目录条目 + 安装状态。 */
export interface SttModelInfo {
  id: string;
  kind: SttModelKind;
  /** 组成文件（SenseVoice 为权重 + 词表 + VAD 三文件）。 */
  files: SttModelFile[];
  languages: "multilingual" | "english";
  description: string;
  status: SttModelStatus;
  /** 最近一次下载失败原因（无记录时缺省）。 */
  last_error?: string;
}

/** GET /v1/stt/models 响应。 */
export interface SttModelsResponse {
  models: SttModelInfo[];
}

/** 实时转写 WS 下行事件（server 桥简化协议）。 */
export type SttRealtimeEvent =
  | { type: "partial"; text: string }
  | { type: "final"; text: string }
  | { type: "error"; message: string }
  | { type: "speech_started" }
  | { type: "speech_stopped" };
