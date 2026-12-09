// 会话模式两轴状态（审批档位 + 工作流状态）：单一事实源，PermissionModeMenu
// 下拉与 PlanChip 共同消费。变更来源（写入路径统一走 apply）：
// - 会话切换 REST 加载（PermissionModeMenu useEffect，切换时的纠偏权威）；
// - mode_changed notice 事件桥（chatStore.applyEvent）——覆盖斜杠命令 / 模型自主
//   EnterPlanMode / plan 审批自动退出 / 其他端的切换（对齐 dsh plan/mode 状态同步）。
// 组件不本地缓存两轴、不做乐观写，避免多端切换时状态失真。

import { create } from "zustand";
import type { ApprovalTier, WorkflowState } from "../types/config";

interface ModeState {
  workflow: WorkflowState;
  tier: ApprovalTier;
  /** 成对写入两轴（mode_changed 载荷回填 / REST 加载回填）。 */
  apply: (workflow: WorkflowState, tier: ApprovalTier) => void;
}

export const useModeStore = create<ModeState>((set) => ({
  workflow: "normal",
  tier: "auto",
  apply: (workflow, tier) => set({ workflow, tier }),
}));
