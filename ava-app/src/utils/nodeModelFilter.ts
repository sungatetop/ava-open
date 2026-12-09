/**
 * 创作画布模型过滤工具
 *
 * 根据节点类型过滤可用的供应商和模型。统一用 ModelEntry 的 task_abilities[] 匹配。
 */
import { CreativeNodeType } from "../types/creativeCanvas";
import { CreativeTaskType, ModelEntry, CreativeProviderConfig } from "../api/creative";

// 节点类型 → 创作任务类型映射（与后端 CreativeTaskType snake_case 对齐）
const NODE_TO_TASK_TYPE_MAP: Record<CreativeNodeType, CreativeTaskType[]> = {
  text_input: [],
  image_input: [],
  audio_input: [],
  video_input: [],
  text_to_image: ["text_to_image"],
  text_image_to_image: ["text_image_to_image"],
  image_edit: ["image_edit"],
  text_to_video: ["text_to_video"],
  image_to_video: ["text_image_to_video"],
  reference_to_video: ["reference_to_video"],
  video_edit: ["video_edit"],
  text_to_speech: ["text_to_speech"],
  speech_to_text: ["speech_to_text"],
  text_process: ["text_process"],
  file_output: [],
  image_preview: [],
  video_preview: [],
  audio_preview: [],
};

export function getSupportedTaskTypes(nodeType: CreativeNodeType): CreativeTaskType[] {
  return NODE_TO_TASK_TYPE_MAP[nodeType] || [];
}

export function nodeNeedsModel(nodeType: CreativeNodeType): boolean {
  return getSupportedTaskTypes(nodeType).length > 0;
}

/** 模型条目是否匹配任意一个节点任务类型。task_abilities[] 为非互斥能力集合，
 *  匹配按“数组交集非空”处理。 */
function hasTask(m: ModelEntry, taskTypes: CreativeTaskType[]): boolean {
  return taskTypes.some((tt) => m.task_abilities?.includes(tt));
}

export function getAvailableProvidersForNode(
  providers: CreativeProviderConfig[],
  modelsByProvider: Record<string, ModelEntry[]>,
  nodeType: CreativeNodeType
): CreativeProviderConfig[] {
  const taskTypes = getSupportedTaskTypes(nodeType);
  if (taskTypes.length === 0) return [];
  return providers.filter((p) => {
    const models = modelsByProvider[p.id] || [];
    return models.some((m) => hasTask(m, taskTypes));
  });
}

export function getAvailableModelsForNode(
  modelsByProvider: Record<string, ModelEntry[]>,
  nodeType: CreativeNodeType,
  providerId?: string
): ModelEntry[] {
  const taskTypes = getSupportedTaskTypes(nodeType);
  if (taskTypes.length === 0) return [];
  if (providerId) {
    return (modelsByProvider[providerId] || []).filter((m) => hasTask(m, taskTypes));
  }
  return Object.values(modelsByProvider).flat().filter((m) => hasTask(m, taskTypes));
}
