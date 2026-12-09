import { useEffect, useState } from "react";
import {
  ChevronDown,
  Check,
  Shield,
  ShieldCheck,
  ShieldAlert,
  SlidersHorizontal,
  type LucideIcon,
} from "lucide-react";
import { sessionsApi } from "../../../api/sessions";
import { useChatStore } from "../../../store/chatStore";
import { useModeStore } from "../../../store/modeStore";
import { useToastStore } from "../../../store/toastStore";
import { PopoverPanel } from "../../common/PopoverPanel";
import { Tooltip } from "../../common/Tooltip";
import type { ApprovalTier } from "../../../types/config";

/** 审批档位展示文案与图标（对齐 codex AskForApproval 预设语义）。 */
const TIER_OPTIONS: {
  tier: ApprovalTier;
  label: string;
  description: string;
  icon: LucideIcon;
}[] = [
  { tier: "manual", label: "手动审批", description: "非只读操作逐次确认", icon: Shield },
  { tier: "auto", label: "自动审批", description: "Critical 风险由 AI 审核，存疑转人工", icon: ShieldCheck },
  { tier: "full", label: "完全放行", description: "全部放行，不弹窗", icon: ShieldAlert },
  { tier: "custom", label: "自定义规则", description: "按工具/风险规则决策", icon: SlidersHorizontal },
];

/** 输入区工具栏的审批档位下拉（四档）。plan 工作流状态不在此处切换：
 * 激活态由 PlanChip（事件驱动）承载，档位/工作流两轴状态统一由 modeStore 消费。 */
export function PermissionModeMenu() {
  const [open, setOpen] = useState(false);
  const [confirmFull, setConfirmFull] = useState(false);
  const sessionId = useChatStore((s) => s.currentSessionId);
  const tier = useModeStore((s) => s.tier);

  // 会话切换时加载两轴状态回填 modeStore（纠偏权威；此后由 mode_changed 事件桥增量同步）。
  useEffect(() => {
    if (!sessionId) return;
    let cancelled = false;
    Promise.all([sessionsApi.getApprovalTier(sessionId), sessionsApi.getWorkflowState(sessionId)])
      .then(([tierRes, wfRes]) => {
        if (cancelled) return;
        if (TIER_OPTIONS.some((m) => m.tier === tierRes.tier)) {
          useModeStore.getState().apply(wfRes.workflow, tierRes.tier);
        }
      })
      .catch((err) => console.error("[chat] 加载权限状态失败:", err));
    return () => {
      cancelled = true;
    };
  }, [sessionId]);

  const handleSelectTier = async (next: ApprovalTier) => {
    if (!sessionId) return;
    // full 模式需二次确认（对齐 codex open_full_access_confirmation）。
    if (next === "full" && !confirmFull) {
      setConfirmFull(true);
      return;
    }
    setConfirmFull(false);
    const toast = useToastStore.getState();
    try {
      await sessionsApi.setApprovalTier(sessionId, next);
      // 档位回显由 mode_changed 事件桥驱动（无乐观写）。
      setOpen(false);
      // 切档后以服务端未决表重挂在途审批卡：auto 档 critic 转人工请求若在
      // 运行中丢失（WS 断线窗口/误清理），切档即可恢复审批按钮（UX 缺陷②）。
      void useChatStore.getState().refreshPendingApprovals(sessionId);
      const meta = TIER_OPTIONS.find((m) => m.tier === next);
      toast.addToast("success", "审批档位已切换", meta?.description ?? next);
    } catch (err) {
      console.error("[chat] 切换审批档位失败:", err);
      toast.addToast(
        "error",
        "审批档位切换失败",
        err instanceof Error ? err.message : String(err),
      );
    }
  };

  const current = TIER_OPTIONS.find((m) => m.tier === tier) ?? TIER_OPTIONS[1];
  const CurrentIcon = current.icon;

  return (
    <div className="relative">
      <Tooltip content="审批档位" side="top">
        <button
          onClick={() => setOpen((v) => !v)}
          aria-label="审批档位"
          className={`input-tool-btn ${open ? "input-tool-btn-active" : ""}`}
        >
          <CurrentIcon size={14} />
          <span className="input-tool-btn-label">{current.label}</span>
          <ChevronDown size={12} />
        </button>
      </Tooltip>
      {open && (
        <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => { setOpen(false); setConfirmFull(false); }} />
      )}
      <PopoverPanel
        open={open}
        dir="up"
        className="absolute left-0 bottom-[calc(100%+6px)] z-[var(--z-dropdown)] w-56 rounded-md bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] theme-transition"
      >
        {confirmFull && (
          <div className="border-b border-[var(--color-border-default)] px-3 py-2.5">
            <div className="mb-1.5 text-xs font-semibold text-[var(--color-error)]">
              确认完全放行？
            </div>
            <div className="mb-2 text-11 text-[var(--color-text-tertiary)]">
              所有工具将自动放行，不再弹窗确认。请谨慎操作。
            </div>
            <div className="flex gap-1.5">
              <button
                onClick={() => void handleSelectTier("full")}
                className="flex-1 rounded-sm bg-[var(--color-error)] px-2 py-1 text-11 font-semibold text-[var(--color-bg-panel)] hover:bg-[var(--color-error-hover)]"
              >
                确认放行
              </button>
              <button
                onClick={() => setConfirmFull(false)}
                className="flex-1 rounded-sm border border-[var(--color-border-default)] px-2 py-1 text-11 text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
              >
                取消
              </button>
            </div>
          </div>
        )}
        {TIER_OPTIONS.map((m) => {
          const Icon = m.icon;
          return (
            <button
              key={m.tier}
              onClick={() => void handleSelectTier(m.tier)}
              className={`flex w-full items-start gap-2 px-3 py-2 text-left transition-colors ${
                m.tier === tier
                  ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                  : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
              }`}
            >
              <Icon size={14} className="mt-0.5 shrink-0" />
              <span className="min-w-0 flex-1">
                <span className="block text-12 font-semibold">{m.label}</span>
                <span className="block text-11 text-[var(--color-text-tertiary)]">
                  {m.description}
                </span>
              </span>
              {m.tier === tier && <Check size={14} className="mt-0.5 shrink-0" />}
            </button>
          );
        })}
      </PopoverPanel>
    </div>
  );
}
