// TTS（语音合成）API。
// 设置经 /v1/settings 的 tts 分节读写（零新增协议），合成经 /v1/tts/synthesize，
// speak 产物读取经 /v1/tts/audio（仅限服务端缓存目录内路径）。

import { api, getBlob, postBlob } from "./client";
import type { TtsSettings } from "../types/tts";

export const ttsApi = {
  /** 读取 tts 分节（GET /v1/settings 全量后取 tts 字段）。 */
  getSettings: async (): Promise<TtsSettings> => {
    const all = await api.get<Record<string, unknown>>("/v1/settings");
    return (all.tts ?? {}) as TtsSettings;
  },
  /** patch 语义更新 tts 分节，返回更新后的完整分节。 */
  saveSettings: (patch: Partial<TtsSettings>) =>
    api.put<TtsSettings>("/v1/settings", { section: "tts", patch }),
  /** 合成文本 → WAV Blob（试听/直调用，走 HTTP SSE 云线）。 */
  synthesize: (text: string, voice?: string, speed?: number) =>
    postBlob("/v1/tts/synthesize", {
      text,
      ...(voice ? { voice } : {}),
      ...(speed !== undefined ? { speed } : {}),
    }),
  /** 读取 speak 产物 → 播放用 objectURL（调用方负责 URL.revokeObjectURL）。 */
  audioObjectUrl: async (path: string): Promise<string> => {
    const blob = await getBlob(`/v1/tts/audio?path=${encodeURIComponent(path)}`);
    return URL.createObjectURL(blob);
  },
};
