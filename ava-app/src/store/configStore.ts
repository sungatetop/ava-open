import { create } from "zustand";
import { AppConfig } from "../types/config";

interface ConfigState {
  config: AppConfig | null;
  setConfig: (config: AppConfig) => void;
  updateConfig: (patch: Partial<AppConfig>) => void;
}

export const useConfigStore = create<ConfigState>((set) => ({
  config: null,
  setConfig: (config) => set({ config }),
  updateConfig: (patch) =>
    set((state) => ({ config: { ...(state.config || {}), ...patch } })),
}));
