import { create } from "zustand";
import {
  ModelEntry,
  CreativeDefaults,
  creativeApi,
} from "../api/creative";
import type { CreativeTaskType } from "../api/models";
import type { ProviderItem, ModelRecordDTO } from "../types/models";
import { CreativeCanvasConfig, CreativeEdge, CreativeNode, NodeStatus } from "../types/creativeCanvas";
import { useToastStore } from "./toastStore";

/** 已知创作供应商白名单（对齐 Rust ava_providers::is_known_creative_vendor）。
 *  统一命名：dashscope / moonshot，不再保留 aliyun / kimi 旧别名。
 */
const KNOWN_CREATIVE_VENDORS = new Set([
  "dashscope",
  "openai",
  "openai_compat",
  "minimax",
  "moonshot",
  "deepseek",
  "zhipu",
  "zhipuai",
  "glm",
  "volcengine",
]);

/** 创作侧供应商只读条目（与旧 CreativeProviderConfig 字段兼容，便于 UI 展示）。 */
export interface CreativeVendorInfo {
  id: string;
  name: string;
  provider_type: string;
  base_url: string;
  /** 密钥占位（已配置为 "****"，否则空串）——仅用于展示"已配置/未配置"，不含明文。 */
  api_key: string;
  enabled: boolean;
}

/** 从模型引擎目录派生出创作供应商列表 + 模型（P2-d-4 起**单一数据主体 = models[] 平铺记录**）。
 *
 *  过滤规则：供应商 `name` ∈ 已知创作厂商白名单；模型按 `providerName` 归组。
 *  任务能力：**唯一信源是后端 models 表**——直接消费记录 `entry.task_abilities` /
 *  `entry.prices` / `entry.kind`（后端 build_entry 一次性解析存储），前端零派生。 */
export function deriveCreativeFromProviders(
  providers: ProviderItem[],
  models: ModelRecordDTO[],
  hasKey: (name: string) => boolean = () => true,
): { vendors: CreativeVendorInfo[]; modelsByProvider: Record<string, ModelEntry[]> } {
  const vendors: CreativeVendorInfo[] = [];
  const modelsByProvider: Record<string, ModelEntry[]> = {};

  for (const p of providers) {
    const name = (p.name || "").trim();
    if (!name) continue;
    if (!KNOWN_CREATIVE_VENDORS.has(name.toLowerCase())) continue;

    vendors.push({
      id: name,
      name,
      provider_type: name,
      base_url: p.base_url || "",
      api_key: hasKey(name) ? "****" : "",
      enabled: true,
    });

    modelsByProvider[name] = models
      .filter((r) => r.providerName === name)
      .map((r) => ({
        ...r.entry,
        task_abilities: (r.entry.task_abilities || []) as CreativeTaskType[],
        prices: r.entry.prices || [],
        // ModelEntry 收窄语义：null（未配置）归一为 undefined。
        description: r.entry.description ?? undefined,
        context_window: r.entry.context_window ?? undefined,
        input_tokens: r.entry.input_tokens ?? undefined,
        output_tokens: r.entry.output_tokens ?? undefined,
      }) satisfies ModelEntry);
  }

  vendors.sort((a, b) => a.id.localeCompare(b.id));
  return { vendors, modelsByProvider };
}

interface CreativeState {
  // === 供应商 + 模型（统一来自模型引擎；创作侧仅只读，无独立同步动作） ===
  providers: CreativeVendorInfo[];
  modelsByProvider: Record<string, ModelEntry[]>;
  /** 任务类型级默认供应商/模型配置 */
  taskDefaults: CreativeDefaults;

  // === 画布数据 ===
  currentCanvas: CreativeCanvasConfig | null;
  savedCanvases: CreativeCanvasConfig[];
  selectedNodeId: string | null;
  isExecuting: boolean;
  currentNodeId: string | null;

  // === Actions: 供应商/模型 ===
  /** 由 SettingsView 注入模型引擎目录（providers 元数据行 + models[] 平铺记录）。
   *  内部按创作供应商白名单过滤并派生创作任务类型视图 → 写入 providers + modelsByProvider。 */
  setEngineProviders: (
    providers: ProviderItem[],
    models: ModelRecordDTO[],
    hasKeyByName?: (name: string) => boolean,
  ) => void;
  fetchTaskDefaults: () => Promise<void>;
  saveTaskDefaults: (defaults: CreativeDefaults) => Promise<void>;

  // === Actions: 画布管理 ===
  setCurrentCanvas: (canvas: CreativeCanvasConfig | null) => void;
  addSavedCanvas: (canvas: CreativeCanvasConfig) => void;
  createEmptyCanvas: (name: string) => CreativeCanvasConfig;
  updateCanvas: (updater: (canvas: CreativeCanvasConfig) => CreativeCanvasConfig) => void;
  addNode: (node: CreativeNode) => void;
  updateNode: (nodeId: string, data: Partial<CreativeNode>) => void;
  removeNode: (nodeId: string) => void;
  addEdge: (edge: CreativeEdge) => void;
  removeEdge: (edgeId: string) => void;
  setSelectedNode: (nodeId: string | null) => void;
  /** 从后端 user.db 加载已保存画布 */
  fetchSavedCanvases: () => Promise<void>;
  /** 将当前画布持久化到后端 user.db */
  saveCurrentCanvas: () => Promise<void>;
  /** 删除后端中的画布记录 */
  deleteSavedCanvas: (id: string) => Promise<void>;

  // === Actions: 执行 ===
  startExecution: () => void;
  stopExecution: () => void;
  updateNodeStatus: (nodeId: string, status: NodeStatus, progress?: number, result?: string) => void;
}

export const useCreativeStore = create<CreativeState>((set, get) => ({
  providers: [],
  modelsByProvider: {},
  taskDefaults: {},
  currentCanvas: null,
  savedCanvases: [],
  selectedNodeId: null,
  isExecuting: false,
  currentNodeId: null,

  // === 供应商/模型 ===
  setEngineProviders: (providers, models, hasKeyByName) => {
    const { vendors, modelsByProvider } = deriveCreativeFromProviders(
      providers,
      models,
      hasKeyByName || (() => true),
    );
    set({ providers: vendors, modelsByProvider });
  },

  fetchTaskDefaults: async () => {
    try {
      const res = await creativeApi.getDefaults();
      set({ taskDefaults: res.defaults || {} });
    } catch (err) {
      console.error("[CreativeStore] fetchTaskDefaults:", err);
    }
  },

  saveTaskDefaults: async (defaults: CreativeDefaults) => {
    try {
      await creativeApi.saveDefaults(defaults);
      set({ taskDefaults: defaults });
      useToastStore.getState().addToast("success", "已保存", "任务默认模型配置已更新");
    } catch (err) {
      useToastStore.getState().addToast("error", "保存失败", String(err));
      throw err;
    }
  },

  // === 画布管理 ===
  setCurrentCanvas: (canvas) => set({ currentCanvas: canvas, selectedNodeId: null }),

  addSavedCanvas: (canvas) =>
    set((state) => ({
      savedCanvases: [...state.savedCanvases, canvas],
    })),

  createEmptyCanvas: (name) => {
    const now = new Date().toISOString();
    return {
      id: `canvas-${Date.now()}`,
      name,
      output_path: "/outputs/",
      nodes: [],
      edges: [],
      created_at: now,
      updated_at: now,
      version: 1,
    } as CreativeCanvasConfig;
  },

  updateCanvas: (updater) =>
    set((state) => {
      if (!state.currentCanvas) return state;
      return { currentCanvas: updater(state.currentCanvas) };
    }),

  addNode: (node) =>
    set((state) => {
      if (!state.currentCanvas) return state;
      return {
        currentCanvas: {
          ...state.currentCanvas,
          nodes: [...state.currentCanvas.nodes, node],
          updated_at: new Date().toISOString(),
        },
      };
    }),

  updateNode: (nodeId, data) =>
    set((state) => {
      if (!state.currentCanvas) return state;
      return {
        currentCanvas: {
          ...state.currentCanvas,
          nodes: state.currentCanvas.nodes.map((n) => (n.id === nodeId ? { ...n, ...data } : n)),
          updated_at: new Date().toISOString(),
        },
      };
    }),

  removeNode: (nodeId) =>
    set((state) => {
      if (!state.currentCanvas) return state;
      return {
        currentCanvas: {
          ...state.currentCanvas,
          nodes: state.currentCanvas.nodes.filter((n) => n.id !== nodeId),
          edges: state.currentCanvas.edges.filter((e) => e.source !== nodeId && e.target !== nodeId),
          updated_at: new Date().toISOString(),
        },
        selectedNodeId: state.selectedNodeId === nodeId ? null : state.selectedNodeId,
      };
    }),

  addEdge: (edge) =>
    set((state) => {
      if (!state.currentCanvas) return state;
      return {
        currentCanvas: {
          ...state.currentCanvas,
          edges: [...state.currentCanvas.edges, edge],
          updated_at: new Date().toISOString(),
        },
      };
    }),

  removeEdge: (edgeId) =>
    set((state) => {
      if (!state.currentCanvas) return state;
      return {
        currentCanvas: {
          ...state.currentCanvas,
          edges: state.currentCanvas.edges.filter((e) => e.id !== edgeId),
          updated_at: new Date().toISOString(),
        },
      };
    }),

  setSelectedNode: (nodeId) => set({ selectedNodeId: nodeId }),

  // === 画布持久化（user.db） ===
  fetchSavedCanvases: async () => {
    try {
      const res = await creativeApi.listCanvases();
      const canvases: CreativeCanvasConfig[] = res.canvases
        .filter((c) => c.data && c.data.nodes)
        .map((c) => c.data);
      set({ savedCanvases: canvases });
    } catch (err) {
      console.error("[CreativeStore] fetchSavedCanvases:", err);
    }
  },

  saveCurrentCanvas: async () => {
    const canvas = get().currentCanvas;
    if (!canvas) return;
    try {
      await creativeApi.saveCanvas(canvas.id, canvas.name, canvas);
      set((state) => ({
        savedCanvases: state.savedCanvases.some((c) => c.id === canvas.id)
          ? state.savedCanvases.map((c) => (c.id === canvas.id ? canvas : c))
          : [...state.savedCanvases, canvas],
      }));
    } catch (err) {
      useToastStore.getState().addToast("error", "保存失败", "画布保存失败");
      console.error("[CreativeStore] saveCurrentCanvas:", err);
    }
  },

  deleteSavedCanvas: async (id) => {
    try {
      await creativeApi.deleteCanvas(id);
      set((state) => ({
        savedCanvases: state.savedCanvases.filter((c) => c.id !== id),
      }));
    } catch (err) {
      useToastStore.getState().addToast("error", "删除失败", "画布删除失败");
      console.error("[CreativeStore] deleteSavedCanvas:", err);
    }
  },

  // === 执行 ===
  startExecution: () =>
    set({
      isExecuting: true,
      currentNodeId: null,
      ...(get().currentCanvas
        ? {
            currentCanvas: {
              ...get().currentCanvas!,
              nodes: get().currentCanvas!.nodes.map((n) => ({ ...n, status: "idle" as NodeStatus, progress: 0 })),
            },
          }
        : {}),
    }),

  stopExecution: () => set({ isExecuting: false, currentNodeId: null }),

  updateNodeStatus: (nodeId, status, progress, result) =>
    set((state) => {
      if (!state.currentCanvas) return state;
      return {
        currentCanvas: {
          ...state.currentCanvas,
          nodes: state.currentCanvas.nodes.map((n) =>
            n.id === nodeId
              ? { ...n, status, progress: progress ?? n.progress, result: result ?? n.result }
              : n
          ),
        },
        currentNodeId: status === "running" ? nodeId : state.currentNodeId,
      };
    }),
}));

// === 辅助 Hook：获取指定供应商和任务类型的模型列表 ===
export function useToolModels(providerId: string, taskType: string): ModelEntry[] {
  const modelsByProvider = useCreativeStore((s) => s.modelsByProvider);
  const providerModels = modelsByProvider[providerId] || [];
  return providerModels.filter((m) => m.task_abilities?.includes(taskType as never));
}
