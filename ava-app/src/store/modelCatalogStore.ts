// 模型目录单一数据源（设计文档 §5.3：消灭 6 处重复 GET /v1/models 请求）。
// 全应用唯一的 /v1/models 调用点：refresh() 单飞（并发共享同一次请求）。
// P1-g-6 起主数据 = 后端 models 表直出的 models[]（record_view：可空 base_url /
// protocol + api_key_masked + effective），不再 flatten providers[]；
// providers[]（legacy 行，P2-d-4 起仅 name/base_url/has_key 元数据）保留给
// SttSettings 下拉与创作侧供应商白名单过滤，服务商行投影由 models[] 分组派生。
import { useMemo } from "react";
import { create } from "zustand";
import { modelsApi } from "../api/models";
import { PRESET_PROVIDERS } from "../constants/presetProviders";
import { deriveModelKind } from "../utils/modelFilter";
import type {
  ModelEntryDTO,
  ModelKind,
  ModelPolicy,
  ModelRecordDTO,
  ModelRecordWire,
  ProviderItem,
  ProviderRowDTO,
} from "../types/models";
import { useCreativeStore } from "./creativeStore";

/** 预设供应商展示名（「服务商」列显示名回退）。 */
const PRESET_DISPLAY_NAMES = new Map(PRESET_PROVIDERS.map((p) => [p.name, p.displayName] as const));

const KIND_SET = new Set<ModelKind>([
  "chat", "embedding", "reranker", "image_generation", "video_generation", "music_generation",
  "three_d_generation", "realtime_chat", "realtime_asr", "realtime_tts", "realtime_audio_translate", "asr", "tts",
]);

/** wire kind → 合法 ModelKind（未知值回退按名派生）。 */
function kindOf(k: string | undefined, modelId: string): ModelKind {
  return k && KIND_SET.has(k as ModelKind) ? (k as ModelKind) : deriveModelKind(modelId);
}

/** 来源分区：builtin = ava_square 下发的内置模型（登录企业账号后注入，
 *  models 表 source="builtin"）；custom = 用户手动添加的全部模型（经预置
 *  服务商添加也算自定义——预置服务商只是「平台支持哪些供应商接入」的入口，
 *  不产生内置模型）。 */
function sourceOf(w: ModelRecordWire): "builtin" | "custom" {
  return w.source === "builtin" ? "builtin" : "custom";
}

/** record_view（后端 models 表直出）→ 平铺模型记录（ModelRecordDTO，主视图数据形态）。 */
function recordFromWire(w: ModelRecordWire): ModelRecordDTO {
  const kind = kindOf(w.kind, w.model_id);
  const entry: ModelEntryDTO = {
    id: w.id,
    provider_id: w.provider_name,
    model_id: w.model_id,
    name: w.display_name || w.model_id,
    kind,
    task_abilities: w.task_abilities ?? [],
    status: w.enabled ? "active" : "disabled",
    context_window: w.context_window,
    prices: w.prices,
    capabilities: w.capabilities ?? null,
    input_modalities: w.input_modalities,
    output_modalities: w.output_modalities,
  };
  return {
    id: w.id,
    providerName: w.provider_name,
    modelId: w.model_id,
    displayName: w.display_name || w.model_id,
    kind,
    capabilities: w.capabilities ?? null,
    taskAbilities: entry.task_abilities,
    entry,
    enabled: w.enabled,
    source: sourceOf(w),
    baseUrl: w.base_url,
    protocol: w.protocol,
    apiKeyMasked: w.api_key_masked,
    effective: w.effective,
    providerBuiltin: w.provider_builtin ?? undefined,
    providerDisplayName: w.provider_display_name ?? undefined,
    sourceTag: w.source,
    lastTestOk: w.last_test_ok ?? null,
    lastTestAt: w.last_test_at ?? null,
  };
}

/** models[] 按服务商分组 → 轻量服务商行（主视图「服务商」列 / 分组条显示名）。 */
function rowsFromRecords(models: ModelRecordDTO[], hasKeyByName: Map<string, boolean>): ProviderRowDTO[] {
  const map = new Map<string, ProviderRowDTO>();
  for (const m of models) {
    if (map.has(m.providerName)) {
      if (m.apiKeyMasked && !map.get(m.providerName)!.hasKey) map.get(m.providerName)!.hasKey = true;
      continue;
    }
    map.set(m.providerName, {
      name: m.providerName,
      displayName:
        m.providerDisplayName ||
        PRESET_DISPLAY_NAMES.get(m.providerName) ||
        (m.providerName === "custom" ? "自定义" : m.providerName),
      hasKey: Boolean(m.apiKeyMasked) || hasKeyByName.get(m.providerName) === true,
      // 归属服务商行是否预置种子（组级行删除门控 / 服务商网格「预置（只读）」标注）；
      // 与模型来源分区无关——预置服务商下手动添加的模型仍是自定义。
      builtin: m.providerBuiltin === true,
    });
  }
  return [...map.values()];
}

interface ModelCatalogState {
  /** idle=未加载 loading=请求中 ready=就绪 error=失败（可重试）。 */
  status: "idle" | "loading" | "ready" | "error";
  error?: string;
  /** 平铺模型记录（主视图数据形态；P1-g-6 起由后端 models 表直出）。 */
  models: ModelRecordDTO[];
  /** legacy 线格式供应商行（P2-d-4 起仅 name/base_url/has_key 元数据）。
   *  过渡期旧消费点（SttSettings 下拉 / 创作侧白名单过滤）仍直接消费。 */
  providers: ProviderItem[];
  /** 服务商行投影（models[] 分组派生；主视图「服务商」列 / 分组条显示名）。 */
  providerRows: ProviderRowDTO[];
  /** 全局默认对话模型（`provider:model`）。 */
  defaultModel: string;
  /** 场景策略（P2-d-1 起三场景真实值；undefined = 未配置）。 */
  policy: ModelPolicy;
  /** 单飞刷新：并发调用共享同一次请求（消灭 N 处重复 GET /v1/models）。 */
  refresh: () => Promise<void>;
  /** 惰性确保：仅 status === idle 时触发 refresh（消费点挂载时调用）。 */
  ensured: () => Promise<void>;
}

let inFlight: Promise<void> | null = null;

export const useModelCatalogStore = create<ModelCatalogState>((set, get) => ({
  status: "idle",
  models: [],
  providers: [],
  providerRows: [],
  defaultModel: "",
  policy: {},
  refresh: () => {
    if (inFlight) return inFlight;
    set({ status: "loading", error: undefined });
    inFlight = (async () => {
      try {
        const res = await modelsApi.list();
        const providers = res.providers ?? [];
        const wireModels = res.models ?? [];
        const models = wireModels.map(recordFromWire);
        const defaultModel = res.default_model ?? "";
        const hasKeyByName = new Map(providers.map((p) => [p.name, Boolean(p.has_key)] as const));
        set({
          providers,
          models,
          providerRows: rowsFromRecords(models, hasKeyByName),
          defaultModel,
          // 场景策略（P2-d-1）：后端 /v1/models 直读（单请求），null → undefined。
          policy: {
            conversation: res.policy?.conversation ?? undefined,
            autotitle: res.policy?.autotitle ?? undefined,
            embedding: res.policy?.embedding ?? undefined,
          },
          status: "ready",
          error: undefined,
        });
        // 创作侧派生视图换源：由 catalog refresh 统一驱动（原供应商 store 职责并入）。
        useCreativeStore.getState().setEngineProviders(
          providers,
          models,
          (n) => hasKeyByName.get(n) === true,
        );
      } catch (err) {
        set({ status: "error", error: String(err) });
      } finally {
        inFlight = null;
      }
    })();
    return inFlight;
  },
  ensured: () => {
    if (get().status === "idle") return get().refresh();
    return Promise.resolve();
  },
}));

// ── 选择器（对齐设计文档 §5.3）──────────────────────────────

/** 整仓订阅（轻量消费点；列表消费建议用下面的按域选择器避免整仓重渲染）。 */
export function useModelCatalog() {
  return useModelCatalogStore();
}

/** 按唯一 id 取单条平铺记录。 */
export function useModelById(id: string | null | undefined): ModelRecordDTO | undefined {
  return useModelCatalogStore((s) => (id ? s.models.find((m) => m.id === id) : undefined));
}

/** 对话类模型视图。 */
export function useChatModels(): ModelRecordDTO[] {
  const models = useModelCatalogStore((s) => s.models);
  return useMemo(() => models.filter((m) => m.kind === "chat"), [models]);
}

export interface ModelsBySource {
  builtin: ModelRecordDTO[];
  custom: ModelRecordDTO[];
}

/** 主视图来源分区（内置 / 自定义）。内置分区在 ava_square 接入前恒为空。 */
export function useModelsBySource(): ModelsBySource {
  const models = useModelCatalogStore((s) => s.models);
  return useMemo(() => {
    const builtin: ModelRecordDTO[] = [];
    const custom: ModelRecordDTO[] = [];
    for (const m of models) (m.source === "builtin" ? builtin : custom).push(m);
    return { builtin, custom };
  }, [models]);
}

/** 创作域统一视图：声明了任意创作任务能力的模型（kind ∈ 图像/视频生成 天然命中；
 *  语音/音乐类创作模型同样入列，由调用方按 taskAbilities 二次过滤）。 */
export function useCreativeModels(): ModelRecordDTO[] {
  const models = useModelCatalogStore((s) => s.models);
  return useMemo(
    () =>
      models.filter(
        (m) =>
          (m.taskAbilities?.length ?? 0) > 0 ||
          m.kind === "image_generation" ||
          m.kind === "video_generation",
      ),
    [models],
  );
}

/** kind chips 多选过滤（跨来源分区；空列表 = 不过滤）。 */
export function filterByKinds(models: ModelRecordDTO[], kinds: ModelKind[]): ModelRecordDTO[] {
  if (kinds.length === 0) return models;
  const set = new Set(kinds);
  return models.filter((m) => set.has(m.kind));
}

/** 服务商行投影（models[] 分组派生，P1-g-6）。 */
export function useProviderRows(): ProviderRowDTO[] {
  return useModelCatalogStore((s) => s.providerRows);
}

/** 发送前置校验（UX 报告 P0-4，缺陷④）：确保模型目录已加载，判定当前会话是否存在
 *  可用对话模型（会话级选择 → 全局默认）。返回 null = 校验通过；目录加载失败返回
 *  null 交由后端兜底报错（避免网络抖动误拦截）；否则返回引导文案，调用方（主聊天 /
 *  画布聊天发送入口）负责 toast 提示并跳转模型引擎页。 */
export async function resolveChatModelGuard(sessionModel?: string): Promise<string | null> {
  const before = useModelCatalogStore.getState();
  if (before.status !== "ready") await before.refresh(); // 单飞；error 态重试
  const cat = useModelCatalogStore.getState();
  if (cat.status !== "ready") return null;
  const chatModels = cat.models.filter((m) => m.kind === "chat" && m.enabled);
  if (chatModels.length === 0) {
    return "请先在 设置 → 模型引擎 添加服务商并导入对话模型";
  }
  const effective = sessionModel || cat.defaultModel;
  if (!effective || !chatModels.some((m) => m.id === effective)) {
    return "请到 设置 → 模型引擎 → 核心模型设定 选择默认对话模型，或在会话内重新选择模型";
  }
  return null;
}
