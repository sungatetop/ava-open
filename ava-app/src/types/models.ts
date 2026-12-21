// 模型域类型单源（设计文档 §5.4：类型单一来源）。
// 收敛自 src/api/models.ts（API 线类型）与 src/components/settings/model/ProviderSidebar.tsx
// （GET /v1/models 线格式），并新增「以模型为中心」的前端视图类型
// （ModelRecordDTO / ProviderRowDTO / ModelPolicy，见 model-centric-model-engine-plan.md §3）。
// 本文件只放类型，不发请求；请求函数一律在 src/api/ 各域模块。

// ─────────────────────────────────────────────────────────────
// 线类型（与后端 ModelEntry / fetch_models 响应一一对应）
// ─────────────────────────────────────────────────────────────

export type ModelKind =
  | "chat"
  | "embedding"
  | "reranker"
  | "image_generation"
  | "video_generation"
  | "music_generation"
  | "three_d_generation"
  | "realtime_chat"
  | "realtime_asr"
  | "realtime_tts"
  | "realtime_audio_translate"
  | "asr"
  | "tts";

/** 创作任务类型（Rust CreativeTaskType 的 snake_case 序列化）。与 Rust 保持一致：*/
export type CreativeTaskType =
  | "text_to_image"
  | "text_image_to_image"
  | "image_edit"
  | "text_to_video"
  | "text_image_to_video"
  | "reference_to_video"
  | "video_edit"
  | "voice_clone"
  | "text_to_speech"
  | "music_generation"
  | "speech_to_text"
  | "text_process";

export interface ModelPrice {
  /** 价格类别：input/output/image/video/audio/per_second 等，供应商自定义 */
  kind?: string;
  /** 面向用户的文字价格说明（非结构化，如 "¥0.02/千 tokens"），优先用于展示 */
  price_text?: string;
  /** 数值价格（若可解析） */
  price?: number;
  /** 计价单位：tokens / seconds / image / minute 等 */
  unit?: string;
  /** 价格档位名称（如 input_cache_hit、4k 分辨率档位） */
  name?: string;
  /** 时间档位：on_demand / reserved / peak / off_peak 等 */
  time_band?: string;
  /** 价格档位名称（DashScope range_name：Default / 输入<=256k …），单一字符串 */
  range?: string | null;
}

/**
 * 思考强度档位（对齐 dsh / Rust ReasoningEffort serde lowercase）。
 * off 单档驱动思考开关；low~max 为开启思考的力度档。
 */
export type ReasoningEffort = "off" | "low" | "medium" | "high" | "xhigh" | "max";
/** 模型级推理档位声明：档位 → 线协议拼写（对齐 dsh reasoningEfforts / OpenRouter supported_efforts）。 */
export type ReasoningEffortsMap = Partial<Record<ReasoningEffort, string>>;
/**
 * 思考开关的线协议形态（per-route，ADR-001；对齐 Rust ThinkingFormat serde 线值）。
 * 选错的表现是「请求成功但仍在思考」，只能从延迟观测发现。
 */
export type ThinkingFormat = "deepseek" | "qwen" | "qwen_chat_template" | "unsupported";
export type ModelFamily =
  | "default"
  | "gpt5"
  | "gemini3"
  | "deepseek4"
  | "claude"
  | "qwen"
  | "glm"
  | "kimi"
  | "minimax"
  | "grok"
  | "mistral";

export interface SamplingParamsDTO {
  temperature?: number | null;
  top_p?: number | null;
  top_k?: number | null;
}

/** 推理 token 档位（对齐 DashScope model_info 的 reasoning 字段）。 */
export interface ReasoningCapsDTO {
  max_tokens?: number | null;
  input_tokens?: number | null;
  output_tokens?: number | null;
}

export interface ModelCapsDTO {
  kind?: ModelKind | null;
  tools?: boolean;
  vision?: boolean;
  pdf?: boolean;
  parallel_tool_calls?: boolean;
  streaming?: boolean;
  context_window_input?: number | null;
  context_window_output?: number | null;
  max_tool_rounds?: number | null;
  reasoning_effort?: ReasoningEffort | null;
  /** 推理档位声明（探测预填 / 用户编辑；键为档位，值为线协议拼写） */
  reasoning_efforts?: ReasoningEffortsMap | null;
  /** 思考开关线协议形态（缺省 null = 按 DeepSeek 形态渲染） */
  thinking_format?: ThinkingFormat | null;
  sampling?: SamplingParamsDTO | null;
  family?: ModelFamily | null;
  /** 推理 token 档位（仅 DashScope model_info 显式提供时填充） */
  reasoning?: ReasoningCapsDTO | null;
}

/** fetch_models 接口返回的富模型对象。与 Rust fetch_models 响应结构完全对齐：
 *  既有扁平能力字段（tools/vision/.../context_window_input），
 *  也有 ModelEntry 顶层字段（context_window/input_tokens/output_tokens/prices/raw/模态）。
 *  syncModels 把完整对象透传给 updateProvider，绝不丢失字段。 */
export interface FetchedModelDTO {
  id: string;
  name?: string;
  display_name?: string | null;
  description?: string | null;
  status?: string;
  kind?: ModelKind | null;
  context_window?: number | null;
  input_tokens?: number | null;
  output_tokens?: number | null;
  prices?: ModelPrice[];
  tools?: boolean;
  vision?: boolean;
  pdf?: boolean;
  parallel_tool_calls?: boolean;
  streaming?: boolean;
  context_window_input?: number | null;
  context_window_output?: number | null;
  max_tool_rounds?: number | null;
  reasoning_effort?: ReasoningEffort | null;
  reasoning_efforts?: ReasoningEffortsMap | null;
  thinking_format?: ThinkingFormat | null;
  sampling?: SamplingParamsDTO | null;
  family?: ModelFamily | null;
  capabilities?: ModelCapsDTO | null;
  input_modalities?: string[];
  output_modalities?: string[];
  raw?: unknown;
  features?: string[];
  tags?: string[];
  /** 任务处理能力集合（snake_case），由后端 build_entry 一次性解析存储（非互斥） */
  task_abilities?: string[];
  vendor_tag?: string | null;
  inference_provider?: string | null;
  published_at?: string | null;
}

/** 统一模型数据结构（`ModelEntry`，与后端 `providers.models` 一一对应）。
 *  「一行一模型」：单模型可承载多种任务能力（`task_abilities` 非互斥），
 *  供 UI 按 task_abilities 精确筛选。 */
export interface ModelEntryDTO {
  id: string;
  provider_id: string;
  model_id: string;
  name: string;
  kind: ModelKind;
  /** 该条目支持的创作任务类型；由后端 `entry.task_abilities` 直接透传 */
  task_abilities?: string[];
  /** 兼容旧字段：历史数据的 task_types（已废弃，新数据由 task_abilities 承载） */
  task_types?: CreativeTaskType[];
  /** active/inactive/deprecated 等，字符串透传便于扩展 */
  status?: string;
  /** 描述文本 */
  description?: string | null;
  /** 上下文窗口（token），若可获知 */
  context_window?: number | null;
  /** 输入 token 计费档位（若可获知） */
  input_tokens?: number | null;
  /** 输出 token 计费档位（若可获知） */
  output_tokens?: number | null;
  /** 供应商原始价格信息：可能多条（输入/输出/图像/视频等） */
  prices?: ModelPrice[];
  /** 供应商 /models 原始字段，供人工兜底时查看 */
  raw?: unknown | null;
  /** 模型能力（工具/视觉/流式/采样等），由同步或人工编辑写入 */
  capabilities?: ModelCapsDTO | null;
  /** 支持的输入模态（text/image/video/audio/file） */
  input_modalities?: string[];
  /** 支持的输出模态（text/image/video/audio） */
  output_modalities?: string[];
  /** DashScope 原生 features[]：cache / function-calling / structured-outputs … */
  features?: string[];
  /** DashScope 原生 capabilities[] 标签（TG/VU/Reasoning/IG/VG/TTS/ASR …），
   *  作为 kind 派生的唯一信源 */
  tags?: string[];
  /** DashScope 原生 provider 值（qwen/kling/vidu/mini-max …），与 provider_id 区分 */
  vendor_tag?: string | null;
  /** 实际推理方（aliyun-bailian/vidu/kling …） */
  inference_provider?: string | null;
  /** 发布时间（DashScope 格式 "YYYY-MM-DD HH:mm:ss"） */
  published_at?: string | null;
}

export interface ProviderModelDTO {
  name: string;
  display_name?: string;
}

/** 富对象形态：与 ModelEntryDTO 结构对齐，syncModels 全量透传，
 *  后端 merge_config 直接写入，绝不基于 id 做启发式猜测。
 *  仍保留向后兼容：字符串 / {name, display_name?}。 */
export type RichModelDTO = ModelEntryDTO;

export interface CreateProviderBody {
  name: string;
  base_url: string;
  api_key?: string;
  models?: Array<string | ProviderModelDTO | RichModelDTO>;
  capabilities?: Record<string, ModelCapsDTO>;
}

export interface UpdateProviderBody {
  base_url?: string;
  api_key?: string;
  models?: Array<string | ProviderModelDTO | RichModelDTO>;
  capabilities?: Record<string, ModelCapsDTO>;
}

// ─────────────────────────────────────────────────────────────
// GET /v1/models 线格式（原 ProviderSidebar.tsx 内联定义，收敛至此；
// P2-d-4 起 providers[] 不再携带模型/能力条目，models[] 平铺视图为单一数据主体）
// ─────────────────────────────────────────────────────────────

/** 供应商行（GET /v1/models 的 `providers[]` 条目；P2-d-4 起仅含密钥/端点元数据，
 *  模型内容单源于 models[] 平铺视图）。 */
export interface ProviderItem {
  name: string;
  base_url?: string;
  has_key?: boolean;
}

// ─────────────────────────────────────────────────────────────
// 「以模型为中心」前端视图类型（设计文档 §3）
// ─────────────────────────────────────────────────────────────

/** 平铺模型记录：主视图「模型表格」一行的数据形态（providers[] flatten 产物，P0 阶段）。
 *  P1 起由后端 models 表直出同构记录。 */
export interface ModelRecordDTO {
  /** 全局唯一 id：`{provider_name}:{model_id}`（与后端路由键一致；统一用 model_id 构造，修 P13）。 */
  id: string;
  /** 归属服务商名（「服务商」列元数据 / 来源分区依据）。 */
  providerName: string;
  /** 真实模型 id（发给上游的 model 字段）。 */
  modelId: string;
  /** 展示名。 */
  displayName: string;
  /** 大类别（kind 缺失时由 catalog store 按 capabilities → 派生规则回退）。 */
  kind: ModelKind;
  /** 能力标注（取 providers.capabilities[] 中 model === modelId 的那条）。 */
  capabilities?: ModelCapsDTO | null;
  /** 任务能力集合（非互斥）。 */
  taskAbilities?: string[];
  /** 原始模型条目（详情面板 / 编辑兜底用）。 */
  entry: ModelEntryDTO;
  /** 是否启用（models.enabled 承载，行开关 / 编辑弹窗直改）。 */
  enabled: boolean;
  /** 来源分区：builtin = ava_square 下发的内置模型（未接入前恒空）；custom = 用户手动添加的全部模型。 */
  source: "builtin" | "custom";
  // ── P1 起由后端 models 表直出（record_view）：请求配置 + 继承标注 + 密钥掩码 ──
  /** 模型级覆盖 base_url（null = 继承服务商行）。 */
  baseUrl?: string | null;
  /** 模型级覆盖 protocol（null = 继承服务商行）。 */
  protocol?: string | null;
  /** 该模型密钥掩码（后四位；null = 未配置）。 */
  apiKeyMasked?: string | null;
  /** 生效请求配置（继承 / 覆盖标注；测试与详情侧板展示用）。 */
  effective?: EffectiveRequestConfig;
  /** 归属服务商行是否预置种子（行删除门控；与模型来源分区无关）。 */
  providerBuiltin?: boolean;
  /** 归属服务商行显示名（后端下发；custom 行用户命名）。 */
  providerDisplayName?: string | null;
  /** 后端记录来源：manual = 本地维护；synced = 创作同步目录。 */
  sourceTag?: string;
  /** 最近连通性测试结果（P1-4：null = 从未测试；true/false = 上次测试通过/失败）。 */
  lastTestOk?: boolean | null;
  /** 最近连通性测试时间（后端 strftime 产出的 UTC ISO-8601）。 */
  lastTestAt?: string | null;
}

/** 生效请求配置（GET /v1/models models[].effective）。 */
export interface EffectiveRequestConfig {
  base_url: string;
  protocol: string;
  base_url_source: "model" | "provider";
  protocol_source: "model" | "provider";
}

/** GET /v1/models models[] 线格式（后端 record_view，永不回明文密钥）。 */
export interface ModelRecordWire {
  id: string;
  provider_name: string;
  provider_display_name?: string | null;
  provider_builtin?: boolean | null;
  model_id: string;
  display_name: string;
  kind: string;
  source: string;
  enabled: boolean;
  base_url?: string | null;
  protocol?: string | null;
  effective: EffectiveRequestConfig;
  api_key_masked?: string | null;
  capabilities?: ModelCapsDTO | null;
  context_window?: number | null;
  prices?: ModelPrice[];
  task_abilities?: string[];
  input_modalities?: string[];
  output_modalities?: string[];
  last_test_ok?: boolean | null;
  last_test_at?: string | null;
}

/** GET /v1/providers 行 + 协议清单（协议下拉与供应商网格唯一来源）。 */
export interface ProvidersCatalogResponse {
  providers: Array<{
    name: string;
    display_name: string;
    base_url: string;
    protocol?: string | null;
    builtin: boolean;
  }>;
  supported_protocols: string[];
}

/** POST /v1/models 请求体（P1-c-1 CreateModelBody）。 */
export interface CreateModelBody {
  provider_name: string;
  model_id: string;
  display_name?: string;
  /** null/缺省 = 继承服务商行。 */
  base_url?: string | null;
  protocol?: string | null;
  kind?: string;
  capabilities?: ModelCapsDTO;
  prices?: ModelPrice[];
  /** 缺省/空 = 继承服务商组键。 */
  api_key?: string;
  source?: string;
}

/** PATCH /v1/models/{id} 请求体（ModelPatch 白名单；null = 置空回继承，缺省 = 不改）。 */
export interface PatchModelBody {
  display_name?: string;
  base_url?: string | null;
  protocol?: string | null;
  kind?: string;
  enabled?: boolean;
  capabilities?: ModelCapsDTO;
  context_window?: number | null;
  prices?: ModelPrice[];
  /** 提供时重写该模型 SecretStore 键。 */
  api_key?: string;
}

/** POST /v1/models/catalog 目录候选（只列不写；added = 已在 models 表）。 */
export interface CatalogCandidateDTO {
  model_id: string;
  display_name: string;
  kind: string;
  capabilities?: ModelCapsDTO | null;
  context_window_input?: number | null;
  context_window_output?: number | null;
  prices?: ModelPrice[];
  added: boolean;
}

/** POST /v1/models/catalog 成功响应（顶层 code：ok / empty；失败时错误体
 *  `{"code","message"}`，code ∈ auth_failed / unreachable / protocol_mismatch /
 *  discovery_unsupported / invalid_provider / invalid_protocol）。 */
export interface CatalogResponse {
  code: "ok" | "empty";
  message?: string;
  provider_name: string;
  protocol: string;
  models: CatalogCandidateDTO[];
}

/** POST /v1/models/{target}/test 响应（模型级 / 供应商级共用）。 */
export interface TestModelResult {
  ok: boolean;
  target: string;
  kind?: string;
  model_id?: string;
  responded_model?: string | null;
  effective?: EffectiveRequestConfig;
  api_key_masked?: string | null;
  latency_ms?: number;
  error?: string | null;
  /** openai 协议测试通过后顺带探测（P2-④）通过的维度名（如「工具调用」「视觉输入」）。 */
  probed?: string[];
}

/** POST /v1/providers/{name}/sync 响应（统一「刷新目录」入口，P1-5：只增改不删）。 */
export interface SyncProviderResponse {
  ok: boolean;
  provider: string;
  added: number;
  updated: number;
  total: number;
}

/** 服务商行（providers 可维护常量表的可视形态，含 `custom` 占位行）。
 *  行不持密钥、不内嵌模型清单；模型请求配置继承本行默认（base_url / protocol）。 */
export interface ProviderRowDTO {
  name: string;
  /** 展示名（缺失时 UI 回退 name）。 */
  displayName?: string;
  /** 请求地址（继承基线；custom 占位行为空 = 不继承）。 */
  baseUrl?: string;
  /** 是否已配置密钥（后端布尔位，不回传明文）。 */
  hasKey?: boolean;
  /** 是否内置行（custom 占位行 builtin=true 但 name==="custom"，来源分区时按 custom 处理）。 */
  builtin?: boolean;
  /** 协议族（openai_compat / dashscope / …；空 = 按 name 分发，P1 显式化）。 */
  protocol?: string;
}

/** 场景模型策略（辅助场景专用；P0 仅 conversation 有值，P1 起由 model_policy 表承载）。 */
export interface ModelPolicy {
  /** 对话默认模型（`{provider}:{model_id}`）。 */
  conversation?: string;
  /** 会话标题生成模型。 */
  autotitle?: string;
  /** 嵌入模型。 */
  embedding?: string;
}

// ─────────────────────────────────────────────────────────────
// 选择器视图类型（原 MessageInput / useNodeOptions / PropertyPanel 内联定义，收敛至此）
// ─────────────────────────────────────────────────────────────

/** 编排节点模型下拉选项（useNodeOptions / PropertyPanel 共用）。 */
export interface ModelOption {
  id: string;
  displayName: string;
  provider: string;
}
