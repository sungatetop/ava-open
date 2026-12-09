// 内置浏览器标签页 store。

import { create } from "zustand";

/** 内置浏览器标签页。 */
export interface BrowserTab {
  id: string;
  url: string;
  title: string;
  icon?: string;
  isLoading: boolean;
  agentFocused: boolean;
  canGoBack?: boolean;
  canGoForward?: boolean;
  refreshKey?: number;
}

interface BrowserState {
  tabs: BrowserTab[];
  activeTabId: string | null;
  isOpen: boolean;
  setIsOpen: (isOpen: boolean) => void;
  addTab: (url: string, id?: string) => string;
  closeTab: (id: string) => void;
  switchTab: (id: string) => void;
  updateTab: (id: string, updates: Partial<BrowserTab>) => void;
  refreshTab: (id: string) => void;
}

export const useBrowserStore = create<BrowserState>((set) => ({
  tabs: [],
  activeTabId: null,
  isOpen: false,

  setIsOpen: (isOpen) => set({ isOpen }),

  addTab: (url, id) => {
    const newId = id || (globalThis.crypto as Crypto | undefined)?.randomUUID?.() || Math.random().toString(36).substring(7);
    const newTab: BrowserTab = {
      id: newId,
      url,
      title: "Loading...",
      isLoading: true,
      agentFocused: false,
      canGoBack: false,
      canGoForward: false,
    };
    set((state) => ({
      tabs: [...state.tabs, newTab],
      activeTabId: newId,
      isOpen: true,
    }));
    return newId;
  },

  closeTab: (id) => {
    set((state) => {
      const newTabs = state.tabs.filter((t) => t.id !== id);
      let newActiveId = state.activeTabId;
      if (state.activeTabId === id) {
        newActiveId = newTabs.length > 0 ? newTabs[newTabs.length - 1].id : null;
      }
      return { tabs: newTabs, activeTabId: newActiveId, isOpen: newTabs.length > 0 };
    });
  },

  switchTab: (id) => set({ activeTabId: id }),

  updateTab: (id, updates) =>
    set((state) => ({
      tabs: state.tabs.map((t) => (t.id === id ? { ...t, ...updates } : t)),
    })),

  refreshTab: (id) =>
    set((state) => ({
      tabs: state.tabs.map((t) => (t.id === id ? { ...t, refreshKey: Date.now(), isLoading: true } : t)),
    })),
}));
