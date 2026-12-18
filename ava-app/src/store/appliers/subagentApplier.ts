// 聊天事件投影：子代理与 run 收尾事件族——subagent_started / progress / done、run_end。
// 由 chatEventApplier 的 applyChatEvent 按序委托；不归本模块处理的事件返回 null。

import type { Message } from "../../types/chat";
import type { EngineEvent } from "../../types/engine";
import { nextId, noticeToMessage, parseSubagentResultOutput, updateMessage } from "./shared";
import type { ChatRuntimeCtx, ChatRuntimeState } from "./shared";

export function applySubagentEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState | null {
  const { sessionId } = ctx;

  switch (event.type) {
    case "subagent_started": {
      // 兜底：tool_start 已为子智能体委派工具创建分支消息；仅当不存在
      // 运行中的同工具分支时才补建（兼容旧事件序 / 非工具路径触发的委派）。
      const exists = prev.messages.some(
        (m) =>
          m.role === "tool" &&
          m.toolStatus === "running" &&
          m.subagent?.label === event.label,
      );
      if (exists) return prev;
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("sub"),
            role: "tool",
            content: `子智能体启动：${event.label}`,
            timestamp: new Date().toISOString(),
            sessionId,
            toolName: event.label,
            toolStatus: "running",
            subagent: { label: event.label },
          },
        ],
      };
    }

    case "subagent_progress": {
      // 匹配运行中的子 Agent 分支消息（并发多子代理不串门）：
      // 1. agent_id 精确匹配（分支认领后已固化 agent_id）；
      // 2. 尚无 agent_id 的运行分支按创建顺序 FIFO 认领——并行派发的多个
      //    SpawnAgent 按派发顺序启动，progress 首到者依次认领空位分支，
      //    认领即写入 agent_id 固化后续配对。
      // 不再按 label / 委派工具集合兜底（同 label 并发时会全部并入尾分支）；
      // 无匹配目标（如分支已收尾后的迟到 progress）安全丢弃。
      const running = (m: Message) =>
        m.role === "tool" && m.toolStatus === "running" && m.subagent !== undefined;
      const target = event.agent_id
        ? [...prev.messages].reverse().find((m) => running(m) && m.subagent!.agent_id === event.agent_id) ??
          prev.messages.find((m) => running(m) && m.subagent!.agent_id == null)
        : prev.messages.find((m) => running(m) && m.subagent!.agent_id == null);
      if (!target) return prev;
      return {
        ...prev,
        messages: prev.messages.map((m) => {
          if (m.id !== target.id) return m;
          const prevSub = m.subagent;
          const rows = prevSub?.history ?? [];
          let history = rows;
          // 子代理叙述行（live assistant）：thought 为全程正文累积快照（后端直接
          // 拼接，无分隔符），按前缀差值切行按序追加——每轮文本一行，与 reload
          // 路径「每轮一条 assistant 消息」的时间线同构。单行覆盖式更新会把工具
          // 调用之后产生的文本钉在旧行位置，导致分支乱序、尾部 result 去重失配。
          // 先于工具行处理：同一事件既携带新工具启动又携带文本增量时（节流合并），
          // 文本必然产生于该调用之前（模型先叙述再发起调用），先插叙述行保序。
          if (event.thought?.trim()) {
            const isNarr = (r: Message) => r.role === "assistant" && r.id.startsWith("subh-narr-");
            const combined = history.filter(isNarr).map((r) => r.content).join("");
            const thinking = event.thought_thinking ?? undefined;
            const narrRow = (content: string) => ({
              id: nextId("subh-narr"),
              role: "assistant" as const,
              content,
              thinking,
              timestamp: new Date().toISOString(),
            });
            if (event.thought.startsWith(combined)) {
              const delta = event.thought.slice(combined.length);
              // 差值按原文切片存储（不 trim），保证下一轮前缀比对仍成立。
              if (delta.trim()) history = [...history, narrRow(delta)];
            } else {
              // 前缀失配（旧数据混入/行内容被修剪）：兜底重建单行快照置尾。
              history = [...history.filter((r) => !isNarr(r)), narrRow(event.thought)];
            }
          }
          // 过程行生命周期对齐主干工具消息：start 追加 running 行（toolName/toolArgs
          // 随行携带），finish 按 status/result 回填最近一条同名 running 行的 content
          // （StepRow 详情据此展开，与 tool_end 同源）。
          if (event.last_tool_status != null) {
            let at = -1;
            for (let i = history.length - 1; i >= 0; i--) {
              const r = history[i];
              if (r.role === "tool" && r.toolName === event.last_tool && r.toolStatus === "running") {
                at = i;
                break;
              }
            }
            if (at >= 0) {
              history = history.map((r, i) =>
                i === at
                  ? {
                      ...r,
                      content: event.last_tool_result ?? r.content,
                      toolStatus: event.last_tool_status === "error" ? "error" : "success",
                    }
                  : r,
              );
            }
          } else if (event.last_tool) {
            // start 瞬间：last_tool 变化（或同名工具换了入参，JSON 文本比较）才追加，
            // 连续同名调用各占一行。
            const lastRow = history[history.length - 1];
            const lastArgsKey = lastRow?.toolArgs ? JSON.stringify(lastRow.toolArgs) : undefined;
            const nextArgsKey = event.last_tool_args
              ? JSON.stringify(event.last_tool_args)
              : undefined;
            if (lastRow?.toolName !== event.last_tool || lastArgsKey !== nextArgsKey) {
              history = [
                ...history,
                {
                  id: nextId("subh"),
                  role: "tool" as const,
                  toolName: event.last_tool,
                  toolArgs: event.last_tool_args ?? undefined,
                  toolStatus: "running" as const,
                  content: "",
                  timestamp: new Date().toISOString(),
                },
              ];
            }
          }
          return {
            ...m,
            subagent: {
              label: prevSub?.label ?? event.label,
              agent_id: event.agent_id,
              result: prevSub?.result,
              history,
              progress: {
                agent_id: event.agent_id,
                agent_type: event.label,
                thought: event.thought,
                last_tool: event.last_tool ?? undefined,
                tool_count: event.tool_count,
                tokens: event.tokens,
              },
            },
          };
        }),
      };
    }

    case "subagent_done":
      // 收尾子 Agent 分支：结果正文统一写入 subagent.result（reload 侧 DTO 同源，
      // SubAgentBranch 两路径渲染一致，R#9）；content 已由 tool_end 写入引擎
      // 原始 JSON，不再改写。匹配：agent_id 精确归位（并发收尾不串门）；分支尚无
      // agent_id（无 progress 且 tool_end 未回填）时按创建顺序 FIFO 认领首个
      // 运行空位分支。历史轮次分支已有 result 不会被误配；无匹配目标安全丢弃。
      return {
        ...prev,
        messages: updateMessage(
          prev.messages,
          (m) =>
            m.role === "tool" &&
            m.subagent !== undefined &&
            !m.subagent.result &&
            (event.agent_id
              ? m.subagent.agent_id === event.agent_id ||
                (m.subagent.agent_id == null && m.toolStatus === "running")
              : m.subagent.agent_id == null && m.toolStatus === "running"),
          (m) => ({
            ...m,
            toolStatus: "success",
            subagent: {
              ...m.subagent!,
              label: m.subagent!.label,
              result: parseSubagentResultOutput(event.result),
            },
          }),
        ),
      };

    case "run_end": {
      // run 终态单帧（退役 error/interrupted 独立事件）：解锁运行态 + 兜底刷新
      // 文件树。model_error 时追加错误行（noticeToMessage 与历史回读同构，
      // retriable 标记驱动重试按钮）；R4 血缘对键：uuid 命中（重连重放）→
      // 只收尾不重复追加。keepInbox：错误/中断收尾不降级 queued 气泡——后端
      // 错误路径不清队列，未注入条目随下一次 run 继续调度。
      const dup = event.uuid != null && prev.messages.some((m) => m.id === event.uuid);
      const failed = event.outcome === "model_error";
      // 残留工具收尾：run 已到终态，仍在 running 的工具不可能再产出结果（中断 /
      // 模型错误时 harness 不保证补发 ToolEnd）。统一置 interrupted 并清参数流，
      // 否则行首呼吸图标与「执行中… 暂无输出」会永久挂住，视觉上等同仍在思考。
      const finalized = prev.messages.map((m) =>
        m.toolStatus === "running" &&
        (!m.sessionId || !sessionId || m.sessionId === sessionId)
          ? { ...m, toolStatus: "interrupted", streamingArgs: undefined }
          : m,
      );
      return {
        ...prev,
        isLoading: false,
        fileRevision: prev.fileRevision + 1,
        runningSessions: prev.runningSessions.filter((id) => id !== sessionId),
        // 在途审批/提问卡兜底收口：后端 RunEnd 已清扫未决表并逐卡广播
        // `approval_resolved{cancelled}`（正常路径先于本帧到达并精确收卡）；
        // 此处兜底全收，防断线丢帧窗口幻影卡残留。
        pendingApprovals: [],
        activeQuestion: null,
        messages: failed && !dup
          ? [
              ...finalized,
              noticeToMessage(
                "error",
                event.errors?.join("\n") || "模型调用失败",
                sessionId,
                event.uuid ? { id: event.uuid } : undefined,
              ),
            ]
          : finalized,
      };
    }

    default:
      return null;
  }
}
