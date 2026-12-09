// TTS（语音合成）类型。
// 镜像 ava-server AppSettings 的 tts 分节（design docs/ava-audio/design/ava-tts-design.md §3.3/§3.4）。

/** 语音合成设置（/v1/settings 的 tts 分节）。 */
export interface TtsSettings {
  /** 启用后 speak 工具与合成端点可用。 */
  enabled: boolean;
  /** 合成引擎：一期仅 cloud-dashscope（本地 Kokoro 为二期）。 */
  engine: string;
  /** 合成模型（CosyVoice 系列）。 */
  model: string;
  /** 默认音色。 */
  voice: string;
  /** 语速 0.5–2.0。 */
  speed: number;
}

/** 音色选项（CosyVoice 常用音色，试听经 /v1/tts/synthesize）。 */
export interface TtsVoiceOption {
  id: string;
  label: string;
}
