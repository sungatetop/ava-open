import { create } from "zustand";
import { quickCommandsApi } from "../api/quickCommands";
import type { QuickCommand, QuickCommandInput } from "../types/quickCommand";

interface QuickCommandState {
  items: QuickCommand[];
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  /** 全局单次加载：已就绪则直接返回，避免各输入区重复拉取。 */
  ensure: () => Promise<void>;
  /** 强制重新拉取（设置页增删改后调用）。 */
  refresh: () => Promise<void>;
  create: (input: QuickCommandInput) => Promise<QuickCommand>;
  update: (id: string, input: QuickCommandInput) => Promise<QuickCommand>;
  remove: (id: string) => Promise<void>;
}

export const useQuickCommandStore = create<QuickCommandState>((set, get) => {
  const load = async () => {
    set({ status: "loading", error: null });
    try {
      const items = await quickCommandsApi.list();
      set({ items, status: "ready" });
    } catch (err) {
      set({ status: "error", error: err instanceof Error ? err.message : String(err) });
    }
  };

  return {
    items: [],
    status: "idle",
    error: null,
    ensure: async () => {
      if (get().status === "ready" || get().status === "loading") return;
      await load();
    },
    refresh: load,
    create: async (input) => {
      const created = await quickCommandsApi.create(input);
      set((s) => ({ items: sortItems([...s.items, created]), status: "ready" }));
      return created;
    },
    update: async (id, input) => {
      const updated = await quickCommandsApi.update(id, input);
      set((s) => ({
        items: sortItems(s.items.map((c) => (c.id === id ? updated : c))),
        status: "ready",
      }));
      return updated;
    },
    remove: async (id) => {
      await quickCommandsApi.remove(id);
      set((s) => ({ items: s.items.filter((c) => c.id !== id) }));
    },
  };
});

/** 与后端排序口径一致：sort_order 升序，同序按 name。 */
function sortItems(items: QuickCommand[]): QuickCommand[] {
  return [...items].sort((a, b) => a.sort_order - b.sort_order || a.name.localeCompare(b.name));
}
