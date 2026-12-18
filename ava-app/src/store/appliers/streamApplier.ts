// 聊天事件投影：流式产出事件族——投影水位（projection_baseline / projection_delta）、
// assistant 文本与推理增量、step 用量、工具调用参数生成与执行、上下文占比。
// 由 chatEventApplier 的 applyChatEvent 按序委托；不归本模块处理的事件返回 null。

import type { Message } from "../../types/chat";
import type { ContextUsage, EngineEvent } from "../../types/engine";
import { FILE_MUTATING_TOOLS, SUBAGENT_TOOLS, humanizeTool } from "../../constants/toolNames";
import { messageQuestion } from "../../utils/questionResult";
import { addUsage } from "../../utils/tokenUsage";
import { nextId, parseSubagentAgentId, parseWorkflowRun, upsertAssistant, updateMessage } from "./shared";
import type { ChatRuntimeCtx, ChatRuntimeState } from "./shared";

export function applyStreamEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState | null {
  const { sessionId } = ctx;

  switch (event.type) {
    case "projection_baseline": {
      // 投影基线（Phase 3，WS 订阅即发）：pill 读数整体恢复 + 水位归位。此后仅
      // 接受水位更大的 projection_delta（订阅先于快照读取的缓冲窗口内，陈旧
      // delta 防回退）；context_usage 无值投影为 null（pill 消失是合法态）。
      const cu = event.values.context_usage as ContextUsage | null | undefined;
      return { ...prev, contextUsage: cu ?? null, projectionSeq: event.as_of_seq };
    }

    case "projection_delta": {
      // 投影增量（Phase 3，live-only）：单键 whole-value。仅消费 context_usage
      // （pill 双通道之一，与 usage_updated 同源同值互不冲突）；turn_stats 无
      // 前端消费方，直接忽略。陈旧 delta（水位 ≤ 已应用）丢弃防回退。
      if (event.key !== "context_usage") return prev;
      if (event.as_of_seq <= prev.projectionSeq) return prev;
      const cu = event.value as ContextUsage | null | undefined;
      return { ...prev, contextUsage: cu ?? null, projectionSeq: event.as_of_seq };
    }

    case "assistant_delta":
      return {
        ...prev,
        messages: upsertAssistant(
          prev.messages,
          (m) => ({ ...m, content: m.content + event.text }),
          () => ({
            id: nextId("msg"),
            role: "assistant",
            content: event.text,
            timestamp: new Date().toISOString(),
            sessionId,
            pending: true,
          }),
        ),
      };

    case "assistant_message": {
      // R4 血缘对键：uuid 命中（重连重放）→ 跳过。
      if (event.uuid != null && prev.messages.some((m) => m.id === event.uuid)) return prev;
      // 本事件是本轮流式文本的权威定稿：流式参数行（tool_call_start）会插在
      // pending assistant 消息与本事件之间，末条不再是 pending assistant，
      // upsert 的"仅看末条"会误新建同文消息（live 阶段重复渲染的根因）。
      // 改为从后往前定位最近一条 pending assistant（同会话）就地定稿
      // （uuid 回填对齐 tool_end 的 R4 模式）；仅整条流缺失 delta
      // （补齐路径）时才新建。
      const isPendingAssistant = (m: Message) =>
        m.role === "assistant" && m.pending === true && m.sessionId === sessionId;
      if (prev.messages.some(isPendingAssistant)) {
        return {
          ...prev,
          messages: updateMessage(prev.messages, isPendingAssistant, (m) => ({
            ...m,
            id: event.uuid ?? m.id,
            content: event.text,
            pending: false,
          })),
        };
      }
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: event.uuid ?? nextId("msg"),
            role: "assistant",
            content: event.text,
            timestamp: new Date().toISOString(),
            sessionId,
            pending: false,
          },
        ],
      };
    }

    case "step_end": {
      // 一步（一次 LLM 调用）结束：把真实用量与完成时刻回填到该步的 assistant 消息，
      // 供轨迹视图展示真实 token / 耗时（替代按消息时间戳推算的固定 1s 刻度）。
      // 定位规则：从后往前找最近一条 assistant（含 pending），即本步产出的消息。
      // 会话累计用量与消息回填解耦：即使本步无 assistant 可回填，累计仍须生效（ADR-016 D3）。
      const sessionUsage = addUsage(prev.sessionUsage, event.usage);
      const isAssistant = (m: Message) => m.role === "assistant" && m.sessionId === sessionId;
      if (!prev.messages.some(isAssistant)) return { ...prev, sessionUsage };
      return {
        ...prev,
        sessionUsage,
        messages: updateMessage(prev.messages, isAssistant, (m) => ({
          ...m,
          stepUsage: event.usage,
          completedAt: new Date().toISOString(),
          stepIndex: { turn: event.turn, step: event.step },
        })),
      };
    }

    case "reasoning_delta":
      return {
        ...prev,
        messages: upsertAssistant(
          prev.messages,
          (m) => ({ ...m, thinking: (m.thinking ?? "") + event.text }),
          () => ({
            id: nextId("msg"),
            role: "assistant",
            content: "",
            timestamp: new Date().toISOString(),
            sessionId,
            pending: true,
            thinking: event.text,
          }),
        ),
      };

    case "tool_call_start":
      // 流式工具参数生成开始：LLM 正在生成 tool_use 参数（WriteFile 大文件等
      // 场景可持续数十秒），先建「正在生成参数」运行行（toolCallId 锚定），
      // tool_start 到达时按 call_id 复用该行转入执行态。
      {
        const progress = humanizeTool(event.name);
        return {
          ...prev,
          messages: [
            ...prev.messages,
            {
              id: nextId("tool"),
              role: "tool",
              content: `正在生成参数：${progress.pre}${progress.obj}`,
              timestamp: new Date().toISOString(),
              sessionId,
              toolName: event.name,
              toolCallId: event.call_id,
              toolStatus: "running",
            },
          ],
        };
      }

    case "tool_call_delta":
      // 参数生成增量：按 call_id 累积还原参数流（WS 层合帧，渲染频率为每帧
      // 至多一次）；content 仅承载进度短语，参数本体进 streamingArgs 由详情
      // 面板等宽块渲染。
      return {
        ...prev,
        messages: updateMessage(
          prev.messages,
          (m) => m.toolCallId === event.call_id && m.toolStatus === "running",
          (m) => ({
            ...m,
            // 进度短语用中文动作名（不暴露英文工具名）；参数本体仍在 streamingArgs。
            content: `正在生成参数：${(() => {
              const p = humanizeTool(m.toolName ?? "", m.toolArgs);
              return `${p.pre}${p.obj}`;
            })()}（${event.chars} 字符）`,
            streamingArgs: (m.streamingArgs ?? "") + event.delta,
          }),
        ),
      };

    case "tool_start": {
      // 子智能体委派工具：直接创建分支消息（携带 subagent 字段），后续
      // subagent_progress / subagent_done 原地更新，避免与 subagent_started 重复建消息。
      const isSubagentTool = SUBAGENT_TOOLS.has(event.name);
      // 流式参数行复用：tool_call_start 已按 call_id 建行 → 原地转为执行态
      //（开始执行即参数生成完毕）；无流式行（旧边车/非流式路径）才追加新行。
      const hasStreamLine =
        event.call_id != null &&
        prev.messages.some((m) => m.toolCallId === event.call_id && m.toolStatus === "running");
      // 进度文案用中文动作短语（不暴露英文工具名），参数已就绪可带宾语。
      const runningPhrase = humanizeTool(event.name, event.args);
      const runningText = `工具执行中：${runningPhrase.pre}${runningPhrase.obj}`;
      return {
        ...prev,
        // 兜底清理：已被常驻授权放行的工具不再有审批回填，同调用的待审批卡
        // 在 tool_start 时移除，避免幻影审批卡残留。优先按 tool_call_id
        // 精确配对（同一工具调用的两事件同 id）；卡片缺 id 才回退工具名，防止
        // auto 档 critic 转人工的同名待批卡被新一轮调用的 tool_start 误杀。
        pendingApprovals: prev.pendingApprovals.filter((p) => {
          if (p.event.type !== "permission_required" || p.event.request.tool_name !== event.name) {
            return true;
          }
          const cardCallId = p.event.request.tool_call_id;
          if (event.call_id != null && cardCallId != null) {
            return cardCallId !== event.call_id;
          }
          return false;
        }),
        messages: hasStreamLine
          ? updateMessage(
              prev.messages,
              (m) => m.toolCallId === event.call_id && m.toolStatus === "running",
              (m) => ({
                ...m,
                content: runningText,
                toolArgs: event.args,
                streamingArgs: undefined,
                ...(isSubagentTool ? { subagent: { label: event.name } } : {}),
              }),
            )
          : [
              ...prev.messages,
              {
                id: nextId("tool"),
                role: "tool",
                content: runningText,
                timestamp: new Date().toISOString(),
                sessionId,
                toolName: event.name,
                toolArgs: event.args,
                toolStatus: "running",
                ...(isSubagentTool ? { subagent: { label: event.name } } : {}),
              },
            ],
      };
    }

    case "tool_end": {
      const fileChanged = !event.is_error && FILE_MUTATING_TOOLS.has(event.name);
      // 工作流启动工具：从结果 JSON 提取 run 引用，时间线内嵌 WorkflowBranch 分支。
      const workflow =
        event.name === "WorkflowRun" && !event.is_error
          ? parseWorkflowRun(event.result)
          : undefined;
      // AskUserQuestion（R#7）：从结果 JSON 提取 question/answer/cancelled 回填
      // question 字段；tool_end 是该消息 content 的唯一写入点（回答后不再被
      // 乐观改写覆盖，消除瞬时跳变），与历史回读 toMessage 的解析同源。
      const question =
        event.name === "AskUserQuestion" && !event.is_error
          ? messageQuestion(event.result)
          : undefined;
      // 子智能体委派工具收尾时回填 agent_id（结果 JSON 顶层 agentId）：progress/done
      // 事件按 agent_id 精确归位的前提——无 progress 的快速完成分支也能被 done 命中。
      const subagentAgentId =
        SUBAGENT_TOOLS.has(event.name) && !event.is_error
          ? parseSubagentAgentId(event.result)
          : undefined;
      return {
        ...prev,
        fileRevision: prev.fileRevision + (fileChanged ? 1 : 0),
        messages: updateMessage(
          prev.messages,
          // 子智能体分支消息同样由 tool_end 收尾：content 写入引擎原始 JSON
          // （与历史回读一致，R#9），subagent_done 仅补写 subagent.result。
          (m) =>
            m.role === "tool" &&
            // interrupted 也接受收尾：本地中断乐观收尾后，仍在途的 tool_end 可能
            // 随后到达（工具恰在中断瞬间完成），此时以真实结果覆盖中断态。
            (m.toolStatus === "running" || m.toolStatus === "interrupted") &&
            // call_id 优先精确配对（流式参数行 / 并行同名调用）；旧事件流缺失时回退工具名。
            (event.call_id ? m.toolCallId === event.call_id : m.toolName === event.name),
          (m) => ({
            ...m,
            // R4 血缘对键：id 回填为 tool_result 条目 uuid（R2 同源，与 REST 历史
            // 回读 id 一致）；运行态 key 更换发生在收尾瞬间（内容同时定稿）。
            id: event.uuid ?? m.id,
            content:
              event.result ??
              (() => {
                const p = humanizeTool(event.name, m.toolArgs);
                return `工具${event.is_error ? "失败" : "完成"}：${p.pre}${p.obj}`;
              })(),
            toolStatus: event.is_error ? "error" : "success",
            toolReason: event.reason || undefined,
            ...(workflow ? { workflow } : {}),
            ...(question ? { question } : {}),
            ...(m.subagent && subagentAgentId
              ? { subagent: { ...m.subagent, agent_id: subagentAgentId } }
              : {}),
          }),
        ),
      };
    }

    case "usage_updated":
      // 每次模型调用后实时刷新上下文占比（快照随事件下发，长回合无需等 turn_end）。
      return { ...prev, contextUsage: event.context ?? prev.contextUsage };

    default:
      return null;
  }
}
