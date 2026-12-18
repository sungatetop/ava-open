/** chatStore 切片二：消息发送与运行控制（纯搬移，行为不变）。
 *
 *  覆盖 sendMessage（含 /compact、/swarm、/plan、/goal 斜杠命令族与排队/插话
 *  分派）、stopTask、compactSession、recoverCompactionOnReconnect、retrySession。
 *  store 闭包能力（set / get）与 resolveRunningPhase 经 `deps` 注入，切片对
 *  chatStore 仅保留类型依赖。 */

import { openPath } from "@tauri-apps/plugin-opener";
import type { StoreApi } from "zustand";
import { sessionsApi } from "../api/sessions";
import { GOAL_COMMANDS, GOAL_PHASE_LABELS, type GoalCommand } from "../types/goal";
import { friendlyBuiltinModelError } from "../utils/builtinModelError";
import { nextId, compactRunningCard, upsertCompactDivider } from "./chatEventApplier";
import { useToastStore } from "./toastStore";
import { useGoalStore } from "./goalStore";
import { resolveChatModelGuard } from "./modelCatalogStore";
import type { Message } from "../types/chat";
import type { ChatState } from "./chatStore";

/** 消息发送与运行控制切片依赖（由 chatStore 在 create 闭包内注入）。 */
export interface ChatMessageActionDeps {
  set: StoreApi<ChatState>["setState"];
  get: StoreApi<ChatState>["getState"];
  /** 按占用来源判定恢复态（compacting 来源不恢复 isLoading）。 */
  resolveRunningPhase: (
    id: string,
    running: { session_ids: string[]; session_phases?: Record<string, string> },
  ) => { isLoading: boolean; compacting: boolean };
}

/** 消息发送与运行控制动作集合（展开挂载到 useChatStore）。 */
export type ChatMessageActions = Pick<
  ChatState,
  "sendMessage" | "stopTask" | "compactSession" | "recoverCompactionOnReconnect" | "retrySession"
>;

export function createMessageActions(deps: ChatMessageActionDeps): ChatMessageActions {
  const { set, get, resolveRunningPhase } = deps;

  return {

    sendMessage: async (text, attachments, options) => {
      // 未配置对话模型前置校验（UX 报告 P0-4，缺陷④）：发送入口最前置判定可用对话
      // 模型，不可用时 toast 引导并跳转模型引擎页。必须先于「无会话早退」——initChat
      // 因无默认模型失败时欢迎页无会话，若放在早退之后会让发送静默无效（缺陷④实况）；
      // 插话 / 排队（busy 态）不拦截——运行中的回合已通过后端模型解析。
      if (!(get().isLoading || get().compacting)) {
        const guide = await resolveChatModelGuard(options?.model || get().selectedModel);
        if (guide) {
          // 首屏内联接管（UX 报告 P0-4）：不跳设置页，对话区引导条已展开配置表单。
          useToastStore.getState().addToast("warning", "尚未配置可用模型", guide);
          return;
        }
      }
      // 零会话自愈（UX 报告 P0-2）：initChat 在「尚未配置模型」期跳过自动建会话
      // 后，欢迎页长期处于无会话态；用户完成模型配置的首条发送必须自动补建会话
      // 并继续发送，而不是静默丢弃（输入被清空、无会话、无反馈）。补建失败时
      // createNewSession 已 toast 透出，此处直接返回，不再重复提示。
      let { currentSessionId } = get();
      if (!currentSessionId && text.trim()) {
        await get().createNewSession();
        currentSessionId = get().currentSessionId;
        if (!currentSessionId) return;
      }
      if (!currentSessionId || !text.trim()) return;
      // /compact 手动压缩（对齐 claude-code）：无参数即时命令，直接走压缩链路
      //（乐观命令气泡 + POST compact 由 compactSession 承担）；忙碌时提示不静默。
      if (text.trim() === "/compact") {
        const { compacting, isLoading } = get();
        if (compacting || isLoading) {
          useToastStore.getState().addToast("info", "无法压缩", "会话进行中，请等待回合结束后再压缩");
        } else {
          await get().compactSession();
        }
        return;
      }
      // 斜杠命令：识别 /swarm，注入 directive（后端据此 toggle 会话级 swarm 协作单元）。
      // 消息原文（含命令前缀）保留发送与落盘（对齐 dsh：logged text 单一事实源），
      // 显示层由 InlineTokenRenderer 把 /命令 token 装饰为 pill，刷新后不丢失。
      let directive: string | undefined;
      const slashMatch = text.trim().match(/^\/swarm(?:\s+([\s\S]*))?$/i);
      if (slashMatch) {
        directive = "swarm";
      }

      // /plan 规划工作模式（对齐 claude-code plan 命令 + codex plan 模板）：
      // - `/plan <任务描述>`：进入 plan 工作流状态并把任务描述作为用户消息发送——Agent
      //   以只读工具探索并把计划增量写入计划文件（.ava/plans/），ProposePlan 提交审批；
      // - `/plan`：已在 plan 状态时查看计划文件摘要（对齐 claude-code），否则仅进入 plan；
      // - `/plan open`：用系统默认编辑器打开计划文件（Tauri openPath，浏览器回退展示路径）；
      // - `/plan off`：退出 plan 回 Normal；`/plan status`：查询两轴状态。
      const slashPlan = text.trim().match(/^\/plan(?:\s+([\s\S]+))?$/i);
      if (slashPlan) {
        const arg = slashPlan[1]?.trim() ?? "";
        const toast = useToastStore.getState();
        const keyword = arg.toLowerCase();
        if (keyword === "status") {
          try {
            const [tierRes, wfRes] = await Promise.all([
              sessionsApi.getApprovalTier(currentSessionId),
              sessionsApi.getWorkflowState(currentSessionId),
            ]);
            const wf = wfRes.workflow === "plan" ? "plan（只读）" : wfRes.workflow;
            toast.addToast("info", "权限状态", `审批档位：${tierRes.tier} · 工作流：${wf}`);
          } catch (err) {
            console.error("[chat] /plan 查询失败:", err);
            toast.addToast("error", "权限状态查询失败", err instanceof Error ? err.message : String(err));
          }
          return;
        }
        if (keyword === "off") {
          try {
            await sessionsApi.setWorkflowState(currentSessionId, "normal");
            toast.addToast("success", "已退出 plan 模式", "恢复当前审批档位执行");
          } catch (err) {
            console.error("[chat] /plan 切换失败:", err);
            toast.addToast("error", "工作流状态切换失败", err instanceof Error ? err.message : String(err));
          }
          return;
        }
        if (keyword === "open") {
          try {
            const pf = await sessionsApi.getPlanFile(currentSessionId);
            if (pf.exists && pf.absolutePath) {
              try {
                await openPath(pf.absolutePath);
                toast.addToast("success", "计划文件", `已在系统编辑器打开：${pf.path}`);
              } catch {
                // 浏览器端（非 Tauri）无法调用 openPath，回退展示路径。
                toast.addToast("info", "计划文件", pf.absolutePath);
              }
            } else {
              toast.addToast("info", "计划尚未生成", `计划文件 ${pf.path} 尚未创建`);
            }
          } catch (err) {
            console.error("[chat] /plan open 失败:", err);
            toast.addToast("error", "计划文件查询失败", err instanceof Error ? err.message : String(err));
          }
          return;
        }
        // 裸 /plan：已在 plan 状态时查看计划文件摘要（对齐 claude-code plan 命令）。
        if (!arg) {
          try {
            const wf = await sessionsApi.getWorkflowState(currentSessionId);
            if (wf.workflow === "plan") {
              const pf = await sessionsApi.getPlanFile(currentSessionId);
              if (pf.exists) {
                const lines = pf.content.split("\n").length;
                const title = pf.content.split("\n").find((l) => l.trim())?.trim().slice(0, 60) ?? "";
                toast.addToast("info", "计划文件", `${pf.path}（${lines} 行）${title ? `：${title}` : ""}`);
              } else {
                toast.addToast("info", "计划尚未生成", `计划文件 ${pf.path} 尚未创建，Agent 将在规划时增量写入`);
              }
              return;
            }
          } catch (err) {
            console.error("[chat] /plan 查询失败:", err);
          }
        }
        // 进入 plan 工作流状态（含任务描述或裸 /plan）；切换失败则不发送任务，避免无只读保护执行。
        try {
          await sessionsApi.setWorkflowState(currentSessionId, "plan");
          toast.addToast(
            "success",
            "已进入 plan 模式",
            arg
              ? "Ava 将以只读方式探索并给出计划供你审批"
              : "仅允许只读探索，计划提交确认或取消后将自动退出",
          );
        } catch (err) {
          console.error("[chat] /plan 切换失败:", err);
          toast.addToast("error", "权限模式切换失败", err instanceof Error ? err.message : String(err));
          return;
        }
        // 裸 /plan 仅切换状态（不产生对话回合）；带任务描述则原文继续发送
        // （/plan 前缀保留在消息中，模式语义由系统提示注入）。
        if (!arg) return;
      }

      // /goal 指令（v:2：CAS 单入口，相位 active/paused/blocked/complete）。
      // - `/goal <目标>`：持久化目标，并把目标作为普通用户消息发送给 Agent（正常流式响应），
      //   由后端 `<active-goal>` 分节 + continuation 自动续跑推进（轮次上限 max_goal_rounds）。
      // - 控制子命令（status/clear/pause/resume/complete/edit）：本地处理，仅更新 GoalBar
      //   （status 额外以 toast 回报相位/轮次上限），不向对话区追加消息
      //   （桌面端保持消息区干净，不展示原始 JSON）。
      const slashGoal = text.trim().match(/^\/goal\s*([\s\S]*)$/i);
      if (slashGoal) {
        const rest = slashGoal[1]?.trim() ?? "";
        const gs = useGoalStore.getState();
        const lower = rest.toLowerCase();

        const isSubcommand =
          rest === "" ||
          lower === "clear" ||
          GOAL_COMMANDS.includes(lower as GoalCommand) ||
          lower.startsWith("edit ");

        if (isSubcommand) {
          try {
            if (rest === "") {
              await gs.load(currentSessionId);
              const g = useGoalStore.getState().goal;
              if (g) {
                const blocked = g.blocked_reason ? `，阻塞：${g.blocked_reason.message}` : "";
                useToastStore
                  .getState()
                  .addToast(
                    "info",
                    "当前目标",
                    `${g.objective}（${GOAL_PHASE_LABELS[g.phase]}，轮次上限 ${g.max_goal_rounds}${blocked}）`,
                  );
              } else {
                useToastStore.getState().addToast("info", "当前目标", "当前会话无目标");
              }
            } else if (lower === "clear") {
              await gs.clear(currentSessionId);
            } else if (GOAL_COMMANDS.includes(lower as GoalCommand)) {
              await gs.transition(lower as GoalCommand, currentSessionId);
            } else {
              const objective = rest.slice(5).trim();
              if (objective) {
                // 编辑现有目标：保留相位与轮次（complete 相位被服务端拒绝 → 直接新建）。
                await gs.editGoal(objective, currentSessionId);
              }
            }
          } catch (err) {
            useToastStore
              .getState()
              .addToast(
                "error",
                "目标操作失败",
                err instanceof Error ? err.message : String(err),
              );
          }
          // 控制子命令：仅更新 GoalBar，不追加对话消息。
          return;
        }

        // `/goal <目标>`：持久化目标后，原文作为普通用户消息发给 Agent
        // （/goal 前缀保留显示为 pill；目标语义由后端 <active-goal> 分节注入）。
        try {
          await gs.setGoal(rest, currentSessionId);
        } catch (err) {
          // 已有活跃目标（409）时目标未被替换——提示先编辑/完成/清除，但消息照常发送。
          useToastStore
            .getState()
            .addToast(
              "warning",
              "目标未更新",
              err instanceof Error ? err.message : String(err),
            );
        }
      }
      // turn 内插话（对齐 codex steer）：回合进行中允许纯文本插话，下一轮模型调用前
      // 注入并续命；附件 / mention 路由 / 斜杠指令是回合级辅助，不支持插话。
      // 注意 1) mentions 判空必须用 .length：MessageInput 的 extractMentions 恒返回数组
      // （无 mention 时为 []），空数组是 truthy，`!options?.mentions` 会把纯文本误判为不可插话。
      // 注意 2) 不能把 options?.model 当作不可插话条件：MessageInput 在模型列表加载后会把
      // selectedModel 自动设为默认模型（非空），`!options?.model` 恒为 false，会把所有纯文本
      // 插话误判为「切换模型」而拒绝（busy 态 pending bar 永不出现）。模型仅作消息标记。
      const busy = get().isLoading || get().compacting;
      // 提交模式（D1）：运行中提交缺省排队（等待会话结束后自动发送，UI 无模式切换）；
      // 插话（中断当前会话并立即发送）由 QueueDock 推送按钮经 steerNow 显式触发。
      // queue 模式在 run 进行中允许附件/@提及/指令随消息入队（D4：后端以完整消息
      // 本体 admit，轮后消费续跑）。
      const queued = (options?.mode ?? "queue") === "queue";
      const steerEligible =
        !attachments?.length && !directive && !options?.mentions?.length;
      if (busy && (get().compacting || (!steerEligible && !queued))) {
        useToastStore.getState().addToast(
          "info",
          "会话正忙",
          get().compacting
            ? "正在压缩上下文，请稍后再发送"
            : "回合进行中：带附件 / @提及 / 指令（如 /swarm）的消息请等待回合结束、先中断后发送，或改用排队模式",
        );
        return;
      }
      const userMsg: Message = {
        id: nextId("msg"),
        role: "user",
        content: text,
        timestamp: new Date().toISOString(),
        sessionId: currentSessionId,
        model: options?.model,
        // 本回合应答智能体身份（发送时定格，切换后历史不被重贴标签）。
        agentName: get().activeAgent?.agentName ?? "Ava",
        attachments: attachments && attachments.length > 0 ? attachments : undefined,
        // 插话/排队：入队待注入态，收到引擎 input_injected 转正（chatEventApplier）。
        // force（插话发送）立即成为新回合输入，不入队，等 turn_start/message_upserted 转正。
        steerState: busy && !options?.force ? "queued" : undefined,
        steerChannel: busy && !options?.force ? (queued ? "queue" : "steer") : undefined,
        // 乐观标记（尚未被服务端投影确认）：转正路径（mergeProjectedMessage 按
        // id/内容整体替换、turn_start、input_injected 移除）自然清除。WS 保序下
        // pending 气泡存在期间到达的 notice 投影只可能是旧 run 收尾投影——
        // notice 时间序回插跳过 pending 气泡（chatEventApplier），保证「任务已
        // 手动终止」等收尾投影落回旧轮末尾而非本气泡之后。
        pending: true,
      };
      set((s) => ({
        messages: [...s.messages, userMsg],
        isLoading: true,
        runningSessions: busy ? s.runningSessions : [...s.runningSessions, currentSessionId],
      }));
      try {
        // 输入区档位覆盖（全局）；options 显式传入时优先，缺省读档位状态。
        const effort = get().reasoningEffort;
        const resp = await sessionsApi.send(currentSessionId, text, {
          model: options?.model,
          reasoningEffort: options?.reasoningEffort ?? (effort === "default" ? undefined : effort),
          directive,
          mentions: options?.mentions,
          mode: options?.mode ?? (busy ? "queue" : undefined),
          force: options?.force,
          attachments: attachments && attachments.length > 0 ? attachments : undefined,
        });
        // 服务端返回 item_id = 该消息已入队（本端 busy 判定可能与服务端失同步，
        // 如 goal 续跑间隙前端 isLoading 短暂为 false）。D3 身份统一：响应 item_id
        // 与 input_queued 广播同 id，按 id 幂等收敛——广播先到时 reducer 已按服务端
        // id 补插气泡（广播事件无 channel 字段，前端统一按排队处理），本地乐观气泡
        // 成为重复行，移除前把本端提交模式回填到广播行，保证 QueueDock 徽标确定；
        // 否则就地转 queued 并绑定 item_id（input_injected 据此定位转正）。
        if (resp?.item_id) {
          const claimed = get().messages.some((m) => m.steerItemId === resp.item_id);
          set((s) => ({
            messages: claimed
              ? s.messages
                  .filter((m) => m.id !== userMsg.id)
                  .map((m) =>
                    m.steerItemId === resp.item_id && !m.steerChannel && userMsg.steerChannel
                      ? { ...m, steerChannel: userMsg.steerChannel }
                      : m,
                  )
              : s.messages.map((m) =>
                  m.id === userMsg.id
                    ? {
                        ...m,
                        steerState: "queued" as const,
                        steerItemId: resp.item_id,
                        steerChannel: m.steerChannel ?? "queue",
                      }
                    : m,
                ),
          }));
        }
        // 首条消息后端会自动生成标题，刷新会话列表同步标题/更新时间。
        void get().refreshSessions();
      } catch (err) {
        console.error("[chat] sendMessage 失败:", err);
        // 服务不可达（网络层失败，client.ts 打 network 标记）：暂存失败草稿供
        // 输入框回填（B-2 发送错误可见性），toast 给出「原文已保留」的可操作
        // 提示；业务错误维持原状。
        const networkDown = (err as { network?: boolean }).network === true;
        if (networkDown) {
          set({
            failedSend: { sessionId: currentSessionId, text, attachments: attachments ?? null },
          });
        }
        // 发送失败（busy 与非 busy 一致）：移除乐观气泡并 toast 透出后端错误原文
        // （如「未配置对话模型」），避免消息静默留存让用户误以为发送成功。
        // 内置模型 D7 错误（F4）：命中 square 网关三类错误时 toast 友好指引，
        // 未命中保持通用文案（零回归）。
        const friendly = friendlyBuiltinModelError(err);
        useToastStore
          .getState()
          .addToast(
            "error",
            networkDown ? "服务未连接" : (friendly?.title ?? "发送失败"),
            networkDown
              ? "消息未发出，原文已保留在输入框，恢复连接后可重新发送。"
              : (friendly?.detail ?? (err instanceof Error ? err.message : String(err))),
          );
        set((s) => ({
          // 失败一律移除乐观气泡（服务端已拒绝，消息不会被处理）；
          // 插话失败仅移除该气泡（回合仍在进行，不重置 isLoading）。
          messages: s.messages.filter((m) => m.id !== userMsg.id),
          isLoading: busy ? s.isLoading : false,
          runningSessions: busy
            ? s.runningSessions
            : s.runningSessions.filter((id) => id !== currentSessionId),
        }));
      }
    },
    stopTask: async () => {
      const { currentSessionId } = get();
      if (!currentSessionId) return;
      try {
        await sessionsApi.interrupt(currentSessionId);
      } catch (err) {
        console.error("[chat] stopTask 失败:", err);
      }
      set((s) => ({
        isLoading: false,
        // 中断本地立即收尾仍 running 的工具：这些调用不可能再有结果，留 running
        // 会让行首呼吸图标 /「执行中… 暂无输出」永久挂住（run_end 广播到达时
        // 走 chatEventApplier 的同一收尾，幂等）。
        messages: s.messages.map((m) =>
          m.toolStatus === "running" && (!m.sessionId || m.sessionId === currentSessionId)
            ? { ...m, toolStatus: "interrupted", streamingArgs: undefined }
            : m,
        ),
      }));
      // keepInbox（对齐后端 cancel_run 保留语义）：中断后未注入队列保留并随下一
      // 次 run 继续调度，提示用户排队内容未被丢弃（可在 QueueDock 编辑/删除/提升）。
      const pendingCount = get().messages.filter(
        (m) => m.steerState === "queued" && m.sessionId === currentSessionId,
      ).length;
      if (pendingCount > 0) {
        useToastStore
          .getState()
          .addToast("info", "已中断", `${pendingCount} 条待处理消息已保留，将在下次对话时继续处理`);
      }
    },

    compactSession: async () => {
      const { currentSessionId, compacting, isLoading } = get();
      if (!currentSessionId || compacting || isLoading) return;
      // 压缩过程状态（compacting → finished/failed）由事件流驱动。
      set({ compacting: true });
      // /compact 命令消息（对齐 claude-code）：手动压缩以用户命令气泡呈现，服务端
      // compact 入口同步落盘普通 user item（sessions/runtime.rs，作为 compacted
      // notice 的血缘锚点），刷新/重载后历史可追溯触发来源。此处乐观插入仅覆盖
      // live 视图，与重载渲染的持久化气泡同构、不同视图不并存。
      // ⚡compact 运行卡片不在此乐观插入：live 卡片由引擎 notice（kind=compact_running，
      // live-only）单一驱动，避免双写。
      const now = Date.now();
      const sid = currentSessionId;
      set((s) => ({
        messages: [
          ...s.messages,
          {
            id: nextId("msg"),
            role: "user" as const,
            content: "/compact",
            timestamp: new Date(now).toISOString(),
            sessionId: sid,
          },
        ],
      }));
      try {
        await sessionsApi.compact(currentSessionId);
      } catch (err) {
        console.error("[chat] compactSession 失败:", err);
        useToastStore
          .getState()
          .addToast("error", "压缩失败", err instanceof Error ? err.message : String(err));
        // POST 未达后端（无事件回写）：追加失败分隔线（kind 对齐引擎落盘 compact_failed）。
        set((s) => ({
          compacting: false,
          compactionSource: null,
          messages: upsertCompactDivider(s.messages, "compact_failed", "历史对话压缩失败", sid),
        }));
      }
    },

    recoverCompactionOnReconnect: async (sid) => {
      // 运行态权威重校准（§9-2 自愈）：重连 / Lagged 丢帧窗口可能错过 `run_end` 终态帧
      // （messages_state 快照不含 isLoading），busy 只能靠切换会话重拉 /running 兜底——
      // 此处直接以 server 权威运行快照校正：不在运行清单 → 解锁 busy；turn 来源维持
      // 运行态；compacting 来源恢复压缩卡片。快照失败保守不动（等待下一窗口）。
      const { currentSessionId } = get();
      if (sid !== currentSessionId) return;
      const running = await sessionsApi.running().catch(() => null);
      // 快照往返期间可能已切会话，落点必须仍是订阅会话。
      if (!running || get().currentSessionId !== sid) return;
      const phase = resolveRunningPhase(sid, running);
      set((s) => {
        // 压缩卡片补插（防重：live notice 卡片已在则仅对齐压缩态）。
        const needsCompactCard =
          phase.compacting &&
          !s.messages.some((m) => m.role === "notice" && m.notice?.kind === "compact_running");
        return {
          isLoading: phase.isLoading,
          compacting: phase.compacting,
          compactionSource: null,
          runningSessions: running.session_ids,
          messages: needsCompactCard
            ? [...s.messages, compactRunningCard(sid, "manual")]
            : s.messages,
        };
      });
      // 断线窗口可能错过 `approval_resolved{cancelled}` 收卡广播（回合取消 /
      // RunEnd 清扫）：重连后以服务端未决表对账，收敛幻影卡。
      void get().refreshPendingApprovals(sid);
    },

    retrySession: async (sessionId, model) => {
      const { isLoading, compacting } = get();
      if (compacting) {
        useToastStore.getState().addToast("info", "会话正忙", "正在压缩上下文，请稍后再试");
        return;
      }
      if (isLoading) {
        useToastStore.getState().addToast("info", "会话正忙", "回合进行中，请等待回合结束或先中断");
        return;
      }
      // 乐观置运行态（对齐 sendMessage）；后端预检失败（末轮非可重试错误）回滚 + toast。
      set((s) => ({
        isLoading: true,
        runningSessions: s.runningSessions.includes(sessionId)
          ? s.runningSessions
          : [...s.runningSessions, sessionId],
      }));
      try {
        const effort = get().reasoningEffort;
        await sessionsApi.retry(sessionId, model, effort === "default" ? undefined : effort);
        void get().refreshSessions();
      } catch (err) {
        console.error("[chat] retrySession 失败:", err);
        set((s) => ({
          isLoading: false,
          runningSessions: s.runningSessions.filter((id) => id !== sessionId),
        }));
        useToastStore
          .getState()
          .addToast("error", "重试失败", err instanceof Error ? err.message : String(err));
      }
    },
  };
}
