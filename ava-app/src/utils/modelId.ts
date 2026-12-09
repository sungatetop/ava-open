// 模型 id（`provider:model`）解析与构造工具。
// 切分语义与后端 bare_model 对齐（crates/ava-server/src/utils/ids.rs：按首个 `:` 切分），
// 替代各处的兜底子串匹配；`provider:model` 是跨系统契约（会话 / chat completions /
// 编排节点 model_id 均以此形态落库）。

export interface ParsedModelId {
  provider: string;
  modelId: string;
}

/** 按首个 `:` 切分 `provider:model`；无 `:`（裸模型名）返回 null。
 *  例：`dashscope:qwen-max` → `{ provider: "dashscope", modelId: "qwen-max" }`；
 *  `a:b:c` → `{ provider: "a", modelId: "b:c" }`；`qwen-max` → null。 */
export function parseModelId(raw: string): ParsedModelId | null {
  const idx = raw.indexOf(":");
  if (idx === -1) return null;
  return { provider: raw.slice(0, idx), modelId: raw.slice(idx + 1) };
}

/** 构造 `provider:model` 路由键（provider 名 + 真实模型 id，不用展示名）。 */
export function buildModelId(provider: string, modelId: string): string {
  return `${provider}:${modelId}`;
}
