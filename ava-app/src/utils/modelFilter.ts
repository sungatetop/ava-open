// kind 派生兜底（P2-d-2 后本文件仅剩此函数）：
// 后端已统一在 models 表/目录下发时补全派生 kind；本函数仅作为 wire kind 缺失或
// 非法值时的保守兜底（modelCatalogStore.kindOf 使用），不再是选择器的过滤口径。
import type { ModelKind } from "../types/models";

/** kind 缺失/非法时按模型名关键字派生大类。 */
export function deriveModelKind(name: string): ModelKind {
  const n = name.toLowerCase();
  if (/embed/.test(n)) return "embedding";
  if (/rerank/.test(n)) return "reranker";
  if (/asr|whisper|funasr|paraformer|sense-voice|speech-to-text|stt/.test(n)) return "asr";
  if (/tts|cosyvoice|fish-speech|chat-tts|text-to-speech/.test(n)) return "tts";
  if (/suno|musicgen/.test(n)) return "music_generation";
  if (/image-generat|text-to-image|t2i/.test(n)) return "image_generation";
  if (/video-generat|text-to-video|t2v/.test(n)) return "video_generation";
  return "chat";
}
