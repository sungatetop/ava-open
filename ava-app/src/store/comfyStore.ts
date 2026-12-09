// ComfyUI 连接模块状态（连接配置 / 工作流清单 / refresh 进度）。
// token 保存与连接测试留在组件内（secretsApi 直写 + 一次性动作），不进 store。

import { create } from "zustand";
import { comfyApi } from "../api/comfy";
import type { ComfyConnection, ComfyRefreshResult, ComfyWorkflow } from "../api/comfy";

interface ComfyStore {
  connection: ComfyConnection | null;
  workflows: ComfyWorkflow[];
  /** 首次加载（connection + workflows）。 */
  loading: boolean;
  /** refresh 进行中。 */
  refreshing: boolean;
  /** 最近一次 refresh 结果（导入/跳过/失败计数）。 */
  refreshResult: ComfyRefreshResult | null;
  load: () => Promise<void>;
  refresh: () => Promise<void>;
  setConnection: (connection: ComfyConnection) => void;
  /** 更新启用表并同步本地清单。 */
  toggleTool: (name: string, enabledAsTool: boolean) => Promise<void>;
}

/** ComfyUI 设置分区共享状态（来自 /v1/comfy/*）。 */
export const useComfyStore = create<ComfyStore>((set, get) => ({
  connection: null,
  workflows: [],
  loading: false,
  refreshing: false,
  refreshResult: null,

  load: async () => {
    set({ loading: true });
    try {
      const [connection, listing] = await Promise.all([
        comfyApi.getConnection(),
        comfyApi.listWorkflows().catch(() => null), // 未启用时 409：清单置空但不阻塞连接卡片
      ]);
      set({
        connection,
        workflows: listing?.workflows ?? [],
        refreshResult: null,
      });
    } catch (err) {
      console.error("[comfy] load 失败:", err);
    } finally {
      set({ loading: false });
    }
  },

  refresh: async () => {
    set({ refreshing: true, refreshResult: null });
    try {
      const result = await comfyApi.refresh();
      const listing = await comfyApi.listWorkflows().catch(() => null);
      set({ refreshResult: result, workflows: listing?.workflows ?? [] });
    } finally {
      set({ refreshing: false });
    }
  },

  setConnection: (connection) => set({ connection }),

  toggleTool: async (name, enabledAsTool) => {
    await comfyApi.setEnabledAsTool(name, enabledAsTool);
    set({
      workflows: get().workflows.map((w) =>
        w.name === name ? { ...w, enabled_as_tool: enabledAsTool } : w,
      ),
    });
  },
}));
