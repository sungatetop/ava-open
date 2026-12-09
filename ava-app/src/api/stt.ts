// STT（语音输入）API。
// 对接 ava-server /v1/stt/* 端点（设置 / 本地模型管理 / 整段转写）。

import { api } from "./client";
import type {
  SttSettings,
  SttModelsResponse,
} from "../types/stt";

export const sttApi = {
  /** 读取完整设置。 */
  getSettings: () => api.get<SttSettings>("/v1/stt/settings"),
  /** patch 语义更新设置（仅覆盖出现的键），返回更新后的完整设置。 */
  saveSettings: (patch: Partial<SttSettings>) =>
    api.put<SttSettings>("/v1/stt/settings", patch),
  /** 内置模型目录 + 安装状态（含下载进度）。 */
  listModels: () => api.get<SttModelsResponse>("/v1/stt/models"),
  /** 启动后台下载（重复请求 409）。 */
  downloadModel: (id: string) =>
    api.post<{ status: string; model_id?: string }>(`/v1/stt/models/${id}/download`),
  /** 取消在途下载（幂等）。 */
  cancelDownload: (id: string) =>
    api.post<{ cancelled: boolean; model_id: string }>(`/v1/stt/models/${id}/cancel`),
  /** 删除本地模型（含取消在途下载）。 */
  deleteModel: (id: string) =>
    api.delete<{ deleted: boolean; model_id: string }>(`/v1/stt/models/${id}`),
  /** 整段转写：WAV 原始字节（≤8MB）作为 body，query language 覆盖设置语言。 */
  transcribe: (wav: Blob, language?: string) => {
    const q = language && language !== "auto" ? `?language=${encodeURIComponent(language)}` : "";
    return api.postRaw<{ text: string }>(`/v1/stt/transcribe${q}`, wav, "audio/wav");
  },
};
