// 内置浏览器元素拾取 store。

import { create } from "zustand";
import type { BrowserElementReference } from "../types/browser";

interface BrowserElementState {
  pendingElements: BrowserElementReference[];
  isPickerMode: boolean;
  addElement: (element: BrowserElementReference) => void;
  clearAll: () => void;
  setPickerMode: (enabled: boolean) => void;
  togglePickerMode: () => void;
}

export const useBrowserElementStore = create<BrowserElementState>((set) => ({
  pendingElements: [],
  isPickerMode: false,

  addElement: (element) =>
    set((state) => ({
      pendingElements: [...state.pendingElements, element],
      isPickerMode: false,
    })),

  clearAll: () => set({ pendingElements: [] }),

  setPickerMode: (enabled) => set({ isPickerMode: enabled }),

  togglePickerMode: () => set((state) => ({ isPickerMode: !state.isPickerMode })),
}));
