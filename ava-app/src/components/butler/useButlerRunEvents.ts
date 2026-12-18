/**
 * 管家会话运行事件订阅：turn_start / run_end 运行态真值、活动条阶段与耗时、
 * 运行中插话排队、交付物汇总。从 ButlerConversation.tsx 抽出（纯移动，无逻辑改动）。
 */

import { useEffect } from "react";
import { connectEvents } from "../../events";
import { useButlerStore } from "../../store/butlerStore";
import { toolActivityLabel } from "./butlerConversationShared";

/** 活动条状态：只表达阶段与耗时，不暴露工具参数与结果。 */
export interface ButlerActivity {
  label: string;
  startedAt: number;
  steps: number;
}

/** 回合失败卡状态：outcome 决定文案与动作。 */
export interface ButlerRunFailure {
  outcome: string;
  detail: string;
}

export interface ButlerRunEventsOptions {
  butlerSessionId: string | null;
  setButlerBusy: (busy: boolean) => void;
  setActivity: (next: ButlerActivity | null | ((prev: ButlerActivity | null) => ButlerActivity | null)) => void;
  setQueued: (next: Array<{ id: string; text: string }> | ((prev: Array<{ id: string; text: string }>) => Array<{ id: string; text: string }>)) => void;
  setStopping: (stopping: boolean) => void;
  stoppingRef: { current: boolean };
  setRunFailure: (next: ButlerRunFailure | null) => void;
  setRunNoReply: (next: boolean) => void;
}

/**
 * butler 会话运行收尾：订阅 per-session 事件流。
 * - turn_start / run_end：运行态真值（置忙/清忙），失败终态落成失败卡；
 * - tool_call_start / step_end / provider_retrying：活动条阶段与耗时（S2），
 *   刻意不展示工具参数与结果，保持表达与执行分离；
 * - deliverables_presented：管家用内置 Present 宣告的交付坐标，汇总进工作台
 *   产物区（复用已有 Present 工具，不新增 butler 专属工具）。
 */
export function useButlerRunEvents({
  butlerSessionId,
  setButlerBusy,
  setActivity,
  setQueued,
  setStopping,
  stoppingRef,
  setRunFailure,
  setRunNoReply,
}: ButlerRunEventsOptions) {
  useEffect(() => {
    if (!butlerSessionId) return;
    const conn = connectEvents(butlerSessionId, {
      onEvent: (event) => {
        const e = event as {
          type?: string;
          name?: string;
          step?: number;
          attempt?: number;
          max_retries?: number;
          outcome?: string;
          errors?: string[];
          id?: string;
          text?: string;
          files?: Array<{ path?: string; display?: string; description?: string }>;
        };
        switch (e.type) {
          case "turn_start":
            setButlerBusy(true);
            setRunFailure(null);
            setRunNoReply(false);
            setActivity({ label: "正在理解你的需求…", startedAt: Date.now(), steps: 0 });
            return;
          case "tool_call_start": {
            const label = toolActivityLabel(e.name ?? "");
            setActivity((a) =>
              a ? { ...a, label } : { label, startedAt: Date.now(), steps: 0 },
            );
            return;
          }
          case "provider_retrying":
            setActivity((a) =>
              a
                ? { ...a, label: `模型服务波动，正在重试（${e.attempt ?? 1}/${e.max_retries ?? 1}）` }
                : a,
            );
            return;
          case "step_end":
            setActivity((a) => (a ? { ...a, steps: Math.max(a.steps, e.step ?? a.steps) } : a));
            return;
          case "input_queued": {
            const qid = e.id ?? "";
            if (!qid) return;
            const qtext = e.text ?? "";
            setQueued((q) =>
              q.some((x) => x.id === qid)
                ? q.map((x) => (x.id === qid ? { id: qid, text: qtext } : x))
                : [...q, { id: qid, text: qtext }],
            );
            return;
          }
          case "input_queued_updated": {
            const qid = e.id ?? "";
            const qtext = e.text ?? "";
            setQueued((q) => q.map((x) => (x.id === qid ? { id: qid, text: qtext } : x)));
            return;
          }
          case "input_injected":
          case "input_queued_cancelled": {
            const qid = e.id ?? "";
            setQueued((q) => q.filter((x) => x.id !== qid));
            return;
          }
          case "run_end": {
            setButlerBusy(false);
            setActivity(null);
            setStopping(false);
            stoppingRef.current = false;
            const outcome = e.outcome ?? "completed";
            setRunFailure(
              outcome === "completed"
                ? null
                : { outcome, detail: (e.errors?.[0] ?? "").slice(0, 160) },
            );
            // 对账后校验「有问无答」（UX 评审 P1-3）：回合正常结束但最后一条
            // 用户发言之后没有任何管家发言（事件丢失 / 模型空响应），本地兜底
            // 提示并可重试末轮；非 completed 终态交给失败卡表达。
            void useButlerStore
              .getState()
              .refreshConversation()
              .then(() => {
                if (outcome !== "completed") {
                  setRunNoReply(false);
                  return;
                }
                const list = useButlerStore.getState().conversation;
                let lastUserIdx = -1;
                for (let i = list.length - 1; i >= 0; i -= 1) {
                  if (list[i]?.role === "user") {
                    lastUserIdx = i;
                    break;
                  }
                }
                const replied =
                  lastUserIdx >= 0 &&
                  list.slice(lastUserIdx + 1).some((it) => it.role === "butler");
                setRunNoReply(lastUserIdx >= 0 && !replied);
              });
            return;
          }
          case "deliverables_presented":
            if (Array.isArray(e.files)) {
              useButlerStore.getState().pushPresented(
                e.files
                  .filter((f): f is { path: string; display?: string; description?: string } =>
                    Boolean(f?.path),
                  )
                  .map((f) => ({ path: f.path, display: f.display, description: f.description })),
                butlerSessionId,
              );
            }
            return;
          default:
            return;
        }
      },
    });
    return () => conn.close();
  }, [butlerSessionId, setButlerBusy, setActivity, setQueued, setStopping, stoppingRef, setRunFailure, setRunNoReply]);
}
