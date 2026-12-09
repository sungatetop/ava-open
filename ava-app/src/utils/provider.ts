/**
 * 根据供应商 ID 获取其对应的 Logo 图片路径。
 * @param providerId 供应商 ID（如 'openai'、'aliyun' 等）
 * @returns Logo 路径或 null
 */
export const getProviderLogo = (providerId: string): string | null => {
  if (!providerId) return null;
  const id = providerId.toLowerCase();

  if (id.includes("openai")) return "/provider-logos/openai.svg";
  if (id.includes("dashscope") || id.includes("aliyun")) return "/provider-logos/aliyun.svg";
  if (id.includes("minimax")) return "/provider-logos/minimax.png";
  if (id.includes("deepseek")) return "/provider-logos/deepseek.png";
  if (id.includes("zhipu")) return "/provider-logos/zhipu.svg";
  if (id.includes("moonshot") || id.includes("kimi")) return "/provider-logos/kimi.svg";
  if (id.includes("volcengine")) return "/provider-logos/volcengine.png";

  return null;
};
