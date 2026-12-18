/**
 * 管家对话的跨窗口动作：转委派、跳转 worker 会话、打开模型设置。
 * 从 ButlerConversation.tsx 抽出（纯移动，无逻辑改动）。
 */

import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { agentTeamsApi } from "../../api/agentTeams";
import { useButlerStore } from "../../store/butlerStore";
import { useChatStore } from "../../store/chatStore";
import { useToastStore } from "../../store/toastStore";
import { useAppViewStore } from "../../store/appViewStore";
import { apiErrorMessage } from "../../api/client";

/** 转委派（FR-4.2）：把建议动作作为指令回发给总管家会话，由它派发 worker。 */
export async function delegateToButler(item: { butlerSessionId?: string | null; suggestion?: string | null }) {
  const target = item.butlerSessionId ?? useButlerStore.getState().butlerSessionId;
  if (!target) return;
  const chat = useChatStore.getState();
  try {
    if (chat.currentSessionId !== target) {
      await chat.activateSession(target);
    }
    await useChatStore.getState().sendMessage(`请委派执行：${item.suggestion ?? ""}`);
  } catch (err) {
    console.error("[butler] 转委派失败:", err);
    // 失败必须可感知（UX 评审 P2-6）：toast 在主窗口与悬浮窗（本组件共用）
    // 均有挂载点，不静默吞错。
    useToastStore.getState().addToast("error", "转委派失败", apiErrorMessage(err));
  }
}

/** L3 系统通知 / L4 必达提醒：实现下沉到 utils（store 的全局事件处理也要用）。 */
export { sendSystemNotice, notifyEscalationOnce } from "../../utils/butlerNotify";

/** 跳主窗口到关联 worker 会话（悬浮窗 → 主窗口跨窗口协作的唯一入口）。 */
export async function focusWorkerSession(sessionId: string | null) {
  if (!sessionId) return;
  try {
    const { emit } = await import("@tauri-apps/api/event");
    await emit("butler:open-session", { sessionId });
    const win = getCurrentWebviewWindow();
    const { getAllWebviewWindows } = await import("@tauri-apps/api/webviewWindow");
    for (const w of await getAllWebviewWindows()) {
      if (w.label === "main") {
        await w.show();
        await w.setFocus();
      }
    }
    void win;
  } catch (err) {
    console.error("[butler] 跳转会话失败:", err);
    useToastStore.getState().addToast("error", "跳转会话失败", apiErrorMessage(err));
  }
}

/**
 * 打开主窗口「模型设置」（管家装配失败 → 未配置模型的引导入口，UX 评审
 * P0-1）：主窗口直接切视图；悬浮窗（独立 Webview）经事件委托主窗口处理，
 * 并把主窗口带到前台。
 */
export async function openModelSettings() {
  const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  if (isTauri) {
    try {
      const win = getCurrentWebviewWindow();
      if (win.label !== "main") {
        const { emit } = await import("@tauri-apps/api/event");
        await emit("butler:open-settings");
        const { getAllWebviewWindows } = await import("@tauri-apps/api/webviewWindow");
        for (const w of await getAllWebviewWindows()) {
          if (w.label === "main") {
            await w.show();
            await w.setFocus();
          }
        }
        return;
      }
    } catch (err) {
      console.debug("[butler] 跨窗口打开模型设置失败:", err);
    }
  }
  useAppViewStore.getState().openSettingsTab("model");
}

/**
 * 团队卡「打开团队」：跳主窗口到智能体团队视图并选中该团队（复用
 * `appViewStore.openTeamSession`）。跨窗口模式与 openModelSettings 一致：
 * 悬浮窗经事件委托主窗口处理，主窗口/浏览器直接切视图。
 */
export async function openTeamDetail(teamId: string) {
  if (!teamId) return;
  const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  if (isTauri) {
    try {
      const win = getCurrentWebviewWindow();
      if (win.label !== "main") {
        const { emit } = await import("@tauri-apps/api/event");
        await emit("butler:open-team", { teamId });
        const { getAllWebviewWindows } = await import("@tauri-apps/api/webviewWindow");
        for (const w of await getAllWebviewWindows()) {
          if (w.label === "main") {
            await w.show();
            await w.setFocus();
          }
        }
        return;
      }
    } catch (err) {
      console.debug("[butler] 跨窗口打开团队失败:", err);
    }
  }
  useAppViewStore.getState().openTeamSession(teamId);
}

/**
 * 给团队派活（W2）：任务消息走 `intervene` 通道——运行中即即时干预，停止态
 * 后端按「任务消息自动启动」语义拉起团队（F2），前端不必先调 `start`。
 *
 * 派活后跳主窗口团队详情（用户能在团队视图里看见任务落地），并把派活事实回发
 * 管家会话留痕：后续追问进度由管家经 `list_teams` 查真值，不靠对话记忆。
 *
 * @returns 是否派活成功（失败已 toast，面板据此决定是否关闭）。
 */
export async function dispatchToTeam(teamId: string, task: string): Promise<boolean> {
  const text = task.trim();
  if (!teamId || !text) return false;
  try {
    await agentTeamsApi.sendMessage(teamId, text);
  } catch (err) {
    console.error("[butler] 给团队派活失败:", err);
    useToastStore.getState().addToast("error", "派活失败", apiErrorMessage(err));
    return false;
  }
  await openTeamDetail(teamId);
  const butler = useButlerStore.getState().butlerSessionId;
  if (butler) {
    try {
      const chat = useChatStore.getState();
      if (chat.currentSessionId !== butler) await chat.activateSession(butler);
      await useChatStore
        .getState()
        .sendMessage(`已把任务派给团队（id:${teamId}）："${text.slice(0, 80)}"。请跟进进展。`);
    } catch (err) {
      // 留痕失败不影响派活结果（任务已投递），仅记录，不打断用户。
      console.error("[butler] 派活留痕回发失败:", err);
    }
  }
  return true;
}
