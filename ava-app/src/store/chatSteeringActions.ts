/** chatStore 切片三：插话与排队（纯搬移，行为不变）。
 *
 *  覆盖待注入插话的取消 / 编辑 / 立即发送（cancelSteering / editSteering /
 *  steerNow，均为乐观更新 + 409 回滚）。store 闭包能力（set / get）经 `deps`
 *  注入，切片对 chatStore 仅保留类型依赖。 */

import type { StoreApi } from "zustand";
import { sessionsApi } from "../api/sessions";
import { useToastStore } from "./toastStore";
import type { ChatState } from "./chatStore";

/** 插话与排队切片依赖（由 chatStore 在 create 闭包内注入）。 */
export interface ChatSteeringActionDeps {
  set: StoreApi<ChatState>["setState"];
  get: StoreApi<ChatState>["getState"];
}

/** 插话与排队动作集合（展开挂载到 useChatStore）。 */
export type ChatSteeringActions = Pick<
  ChatState,
  "cancelSteering" | "editSteering" | "steerNow"
>;

export function createSteeringActions(deps: ChatSteeringActionDeps): ChatSteeringActions {
  const { set, get } = deps;

  return {

    cancelSteering: async (sessionId, msgId, itemId) => {
      // 乐观删除：气泡先移除；409（已注入/不存在）回滚并提示。
      const snapshot = get().messages.find((m) => m.id === msgId);
      set((s) => ({ messages: s.messages.filter((m) => m.id !== msgId) }));
      try {
        await sessionsApi.cancelSteering(sessionId, itemId);
      } catch (err) {
        console.error("[chat] cancelSteering 失败:", err);
        if (snapshot) {
          set((s) => ({ messages: [...s.messages, snapshot] }));
        }
        useToastStore.getState().addToast("error", "取消失败", "该插话已注入或不存在");
      }
    },

    editSteering: async (sessionId, msgId, itemId, text) => {
      // 乐观更新：文本先改；409（已注入/不存在）回滚并提示。
      const snapshot = get().messages.find((m) => m.id === msgId);
      set((s) => ({
        messages: s.messages.map((m) => (m.id === msgId ? { ...m, content: text } : m)),
      }));
      try {
        await sessionsApi.updateSteering(sessionId, itemId, text);
      } catch (err) {
        console.error("[chat] editSteering 失败:", err);
        if (snapshot) {
          set((s) => ({ messages: s.messages.map((m) => (m.id === msgId ? snapshot : m)) }));
        }
        useToastStore.getState().addToast("error", "编辑失败", "该插话已注入或不存在");
      }
    },

    steerNow: async (sessionId, msgId, itemId) => {
      // 插话发送：中断当前会话并立即发送该条排队消息。
      // 1) 先把条目移出队列（防强推消费后 follow-up 再重复发送；移除失败继续——
      //    消息文本在手，极端竞态下最坏重复一次，与 dsh 队列竞态语义一致）；
      // 2) 单次 force send：后端忙碌裁决走强推分支——cancel 当前 run + 本输入
      //    暂存 pending_force，run 收尾后立即拉起新 run 消费；空闲则直接开新 run。
      //    旧实现「interrupt + send」两步存在竞态：send 先于 run 收尾到达时消息
      //    入 follow-up 队列，而 Cancelled 收口的 keepInbox 不自动拉起，消息滞留
      //    至用户再发新消息才被消费；force 通道由后端单点裁决消除该竞态。
      // 3) 其余排队条目保留：插话 run 正常收口后由宿主自动续跑（RunExit::Normal
      //    分支拉起排队输入），keepInbox 语义不再被插话路径误触发。
      // 本地收尾（isLoading / running 工具行 / runningSessions）不在此乐观处理，
      // 交给老 run 的 run_end 广播统一收口（chatEventApplier 幂等），随后的新 run
      // turn_start 恢复运行态。
      const msg = get().messages.find((m) => m.id === msgId);
      if (!msg) return;
      try {
        await sessionsApi.cancelSteering(sessionId, itemId);
      } catch (err) {
        console.error("[chat] steerNow 移除队列条目失败（继续发送）:", err);
      }
      set((s) => ({ messages: s.messages.filter((m) => m.id !== msgId) }));
      await get().sendMessage(msg.content, msg.attachments, { force: true });
    },
  };
}
