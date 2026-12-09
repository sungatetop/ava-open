import { useState } from "react";
import { Eye, EyeOff, Loader2 } from "lucide-react";
import { sessionsApi } from "../../../api/sessions";
import { useChatStore } from "../../../store/chatStore";
import { useModeStore } from "../../../store/modeStore";
import { useToastStore } from "../../../store/toastStore";
import { Tooltip } from "../../common/Tooltip";

/** 计划模式激活态 chip（对齐 dsh PlanModeControl）：仅 plan 激活时渲染，非激活
 *  返回 null（工具栏无常驻开关，替代原 Eye 按钮）；hover 图标交换（查看 → 退出
 *  affordance），点击 POST 退出——无乐观写，chip 消失由 mode_changed 事件桥驱动。 */
export function PlanChip() {
  const sessionId = useChatStore((s) => s.currentSessionId);
  const active = useModeStore((s) => s.workflow === "plan");
  const [exiting, setExiting] = useState(false);

  if (!active) return null;

  const handleExit = async () => {
    if (!sessionId || exiting) return;
    setExiting(true);
    const toast = useToastStore.getState();
    try {
      await sessionsApi.setWorkflowState(sessionId, "normal");
      toast.addToast("success", "已退出计划模式", "恢复当前审批档位");
    } catch (err) {
      console.error("[chat] 退出计划模式失败:", err);
      toast.addToast(
        "error",
        "退出计划模式失败",
        err instanceof Error ? err.message : String(err),
      );
    } finally {
      setExiting(false);
    }
  };

  return (
    <Tooltip content="计划模式（只读）— 点击退出" side="top">
      <button
        onClick={() => void handleExit()}
        disabled={exiting}
        aria-label="退出计划模式"
        className="group input-tool-btn input-tool-btn-active"
      >
        {exiting ? (
          <Loader2 size={14} className="animate-spin" />
        ) : (
          <>
            <Eye size={14} className="group-hover:hidden" />
            <EyeOff size={14} className="hidden group-hover:block" />
          </>
        )}
        <span className="input-tool-btn-label">计划中</span>
      </button>
    </Tooltip>
  );
}
