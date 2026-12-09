// kind 大类的中文标签与展示顺序（主视图 kind chips / 行内徽章 / 详情侧板共用）。
// 后端已统一收敛建 kind，本模块长期保留（仅展示层文案，非过滤逻辑）。
import type { ModelKind } from "../types/models";

/** chips / 分组展示顺序（对话类优先，其余按模态归类）。 */
export const MODEL_KIND_ORDER: ModelKind[] = [
  "chat",
  "realtime_chat",
  "embedding",
  "reranker",
  "image_generation",
  "video_generation",
  "music_generation",
  "three_d_generation",
  "asr",
  "tts",
  "realtime_asr",
  "realtime_tts",
  "realtime_audio_translate",
];

const LABEL: Record<ModelKind, string> = {
  chat: "对话",
  embedding: "向量化",
  reranker: "重排",
  image_generation: "图像生成",
  video_generation: "视频生成",
  music_generation: "音乐生成",
  three_d_generation: "3D 生成",
  realtime_chat: "实时对话",
  realtime_asr: "实时语音识别",
  realtime_tts: "实时语音合成",
  realtime_audio_translate: "实时语音翻译",
  asr: "语音识别",
  tts: "语音合成",
};

export function modelKindLabel(kind: ModelKind): string {
  return LABEL[kind] ?? kind;
}
