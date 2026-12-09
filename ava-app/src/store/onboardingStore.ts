import { create } from "zustand";

/** 引导内容版本：步骤或文案调整时递增，老用户会再次看到新版引导。 */
export const ONBOARDING_VERSION = 1;

/** 引导步骤总数（内容定义见 components/onboarding/OnboardingModal.tsx）。 */
export const ONBOARDING_TOTAL_STEPS = 4;

/** 单条引导记录：按「本设备 + 账号」维度持久化于 localStorage。 */
export interface OnboardingRecord {
  version: number;
  status: "completed" | "skipped";
  updatedAt: string;
}

const STORAGE_KEY = "ava.onboarding.records";

function loadRecords(): Record<string, OnboardingRecord> {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, OnboardingRecord>;
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

function persistRecord(userId: string, status: "completed" | "skipped"): void {
  try {
    const records = loadRecords();
    records[userId] = {
      version: ONBOARDING_VERSION,
      status,
      updatedAt: new Date().toISOString(),
    };
    localStorage.setItem(STORAGE_KEY, JSON.stringify(records));
  } catch {
    /* 存储不可用时静默降级，不阻塞引导流程 */
  }
}

/** 读取账号引导记录；null 表示该账号在本设备尚未见过引导（首次）。 */
export function getOnboardingRecord(userId: string): OnboardingRecord | null {
  const record = loadRecords()[userId];
  return record && typeof record.version === "number" ? record : null;
}

/** 打开方式：auto=登录后自动弹出（关闭即持久化）；manual=设置页手动重进（不覆盖历史记录）。 */
export type OnboardingOpenMode = "auto" | "manual";

interface OnboardingState {
  open: boolean;
  step: number;
  /** 当前引导归属的账号 id，用于切号时识别过期实例。 */
  ownerId: string | null;
  mode: OnboardingOpenMode | null;
  openFor: (userId: string, mode: OnboardingOpenMode) => void;
  close: () => void;
  next: () => void;
  prev: () => void;
  /** 完成最后一步：写 completed 并关闭。 */
  complete: () => void;
  /** 任意步骤跳过：auto 模式写 skipped 并关闭。 */
  skip: () => void;
}

function closedState() {
  return { open: false, step: 0, ownerId: null, mode: null } as const;
}

export const useOnboardingStore = create<OnboardingState>((set, get) => ({
  open: false,
  step: 0,
  ownerId: null,
  mode: null,
  openFor: (userId, mode) => {
    // 自动弹出即落盘「已见」（UX 报告 N-5）：记录原先只在 完成/跳过/关闭 三个
    // 出口写入，窗口关闭、刷新或切号前中断都会丢失，导致同一账号下次登录重复
    // 弹出欢迎引导。后续完成会覆盖为 completed，状态仍以最终动作为准。
    if (mode === "auto") persistRecord(userId, "skipped");
    set({ open: true, step: 0, ownerId: userId, mode });
  },
  close: () => {
    const { open, ownerId, mode } = get();
    if (!open) return;
    // 自动流程被直接关闭（Esc/关闭按钮）视为跳过并持久化，避免回访反复打断；
    // 手动重进不覆盖历史记录。
    if (mode === "auto" && ownerId) persistRecord(ownerId, "skipped");
    set(closedState());
  },
  next: () =>
    set((s) => ({ step: Math.min(s.step + 1, ONBOARDING_TOTAL_STEPS - 1) })),
  prev: () => set((s) => ({ step: Math.max(s.step - 1, 0) })),
  complete: () => {
    const { ownerId } = get();
    if (ownerId) persistRecord(ownerId, "completed");
    set(closedState());
  },
  skip: () => {
    const { ownerId, mode } = get();
    if (ownerId && mode === "auto") persistRecord(ownerId, "skipped");
    set(closedState());
  },
}));
