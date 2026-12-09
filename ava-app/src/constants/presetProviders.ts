/**
 * 预设供应商与模型列表（默认 LLM 供应商）。
 * 用户可在「模型引擎」设置中一键恢复这些预设，再补充 API Key 即可使用。
 */
export interface PresetProvider {
  name: string;
  displayName: string;
  base_url: string;
  models: string[];
}

export const PRESET_PROVIDERS: PresetProvider[] = [
  {
    name: "openai",
    displayName: "OpenAI",
    base_url: "https://api.openai.com/v1",
    models: ["gpt-4o", "gpt-4o-mini", "gpt-4-turbo"],
  },
  {
    name: "dashscope",
    displayName: "DashScope",
    base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    models: ["qwen-max", "qwen-plus", "qwen-turbo"],
  },
  {
    name: "minimax",
    displayName: "MiniMax",
    base_url: "https://api.minimaxi.com/v1",
    models: ["MiniMax-Text-01"],
  },
  {
    name: "deepseek",
    displayName: "DeepSeek",
    base_url: "https://api.deepseek.com/v1",
    models: ["deepseek-chat", "deepseek-reasoner"],
  },
  {
    name: "zhipu",
    displayName: "ZhiPu",
    base_url: "https://open.bigmodel.cn/api/paas/v4/",
    models: ["glm-4-plus", "glm-4-air"],
  },
  {
    name: "moonshot",
    displayName: "MoonShot",
    base_url: "https://api.moonshot.cn/v1",
    models: ["moonshot-v1-8k", "moonshot-v1-32k"],
  },
  {
    name: "volcengine",
    displayName: "火山引擎",
    base_url: "https://ark.cn-beijing.volces.com/api/v3",
    models: ["doubao-seed-1-6-250615"],
  },
];
