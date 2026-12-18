// 添加模型弹窗的纯函数/样式常量（纯移动自 AddModelModal.tsx，逻辑不变）。
// 无组件导出文件，与 AdvancedSection.tsx（组件）分离：组件文件混合导出函数/常量会触发 react-refresh 告警。

import type { ModelCapsDTO } from "../../../types/models";

export const inputCls =
  "w-full field px-3 py-2 text-sm font-medium text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)] placeholder:text-[var(--color-text-tertiary)]";
export const labelCls = "mb-1.5 block text-xs font-semibold text-[var(--color-text-primary)]";

/** 高级字段 → capabilities 对象（全部留空则 undefined = 交给后端按 kind 推导）。 */
export function buildAdvancedCaps(a: {
  winIn: number | null;
  winOut: number | null;
  maxToolRounds: number | null;
  vision: boolean;
  thinking: string;
  temperature: number | null;
  topP: number | null;
  topK: number | null;
}): ModelCapsDTO | undefined {
  const caps: ModelCapsDTO = {};
  if (a.winIn != null) caps.context_window_input = a.winIn;
  if (a.winOut != null) caps.context_window_output = a.winOut;
  if (a.maxToolRounds != null) caps.max_tool_rounds = a.maxToolRounds;
  if (a.vision) caps.vision = true;
  if (a.thinking !== "default") caps.reasoning_effort = a.thinking as ModelCapsDTO["reasoning_effort"];
  const sampling: ModelCapsDTO["sampling"] = {};
  if (a.temperature != null) sampling.temperature = a.temperature;
  if (a.topP != null) sampling.top_p = a.topP;
  if (a.topK != null) sampling.top_k = a.topK;
  if (Object.keys(sampling).length > 0) caps.sampling = sampling;
  return Object.keys(caps).length > 0 ? caps : undefined;
}

export type AdvancedState = {
  winIn: number | null;
  winOut: number | null;
  maxToolRounds: number | null;
  vision: boolean;
  thinking: string;
  temperature: number | null;
  topP: number | null;
  topK: number | null;
};
export const EMPTY_ADVANCED: AdvancedState = { winIn: null, winOut: null, maxToolRounds: null, vision: false, thinking: "default", temperature: null, topP: null, topK: null };
