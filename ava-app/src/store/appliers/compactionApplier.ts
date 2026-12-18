// 聊天事件投影：回合收尾与压缩事件族——turn_end、compaction_start / summary / prune / end、
// turn_context、provider_retrying（模型请求重试行开合）。
// 由 chatEventApplier 的 applyChatEvent 按序委托；不归本模块处理的事件返回 null。

import type { EngineEvent } from "../../types/engine";
import { COMPACTED_TEXT, COMPACT_AUTO_TEXT, COMPACT_RUNNING_TEXT, RETRY_ROW_OPEN } from "./shared";
import { compactRunningCard, nextId, updateMessage, upsertCompactDivider } from "./shared";
import type { ChatRuntimeCtx, ChatRuntimeState } from "./shared";

export function applyCompactionEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState | null {
  const { sessionId } = ctx;

  switch (event.type) {
    case "turn_end":
      // 单轮收口（轻载荷）：兜底刷新文件树，覆盖 bash/PowerShell 等间接文件操作；
      // 兜底清压缩态（compacting / compactionSource）：压缩无 turn 语义，终态事件若在
      // 断线窗口丢失，每轮收口是最后的回收点（防「压缩中」孤儿态）。运行态解锁由
      // run_end 统一负责，上下文占用快照随 usage_updated / run_end 下发。
      return {
        ...prev,
        fileRevision: prev.fileRevision + 1,
        compacting: false,
        compactionSource: null,
      };

    case "compaction_start":
      // 压缩子生命周期开启（bracket 开，§6.5）：记录来源（end 无 source 字段，
      // manual 解锁 isLoading 的判定依赖此处）并置压缩态；运行卡片由本事件单一
      // 驱动（补上旧设计中"引擎 notice live 广播"缺位的驱动点），重连恢复已补插
      // 未转正卡片时防重（转正后 content 切终态文案，不会被误判为打开中卡片）。
      return {
        ...prev,
        compacting: true,
        compactionSource: event.source,
        messages: prev.messages.some(
          (m) =>
            m.role === "notice" &&
            m.notice?.kind === "compact_running" &&
            //仅未转正卡片算「已存在」：转正后 content 切终态文案，须放行新卡片。
            (m.content === COMPACT_RUNNING_TEXT || m.content === COMPACT_AUTO_TEXT),
        )
          ? prev.messages
          : [...prev.messages, compactRunningCard(sessionId, event.source)],
      };

    case "compaction_summary": {
      // 压缩摘要（update 态）：分隔线就地转正，前后 token 随事件直带（替代旧
      // persist-先落线 + Finished 回填的两段机制）。R4 uuid 同源对键：uuid 即落盘
      // compacted notice 条目 id——persist 先经 message_upserted 投影建线时命中
      // 短路；后到时以 uuid 为 id 转正 / 建线，重读投影（toMessage）同 id 收敛，
      // 双到达顺序均不产生重复分隔线。摘要正文不进消息流（固定文案，与重读同构）。
      if (event.uuid != null && prev.messages.some((m) => m.id === event.uuid)) return prev;
      return {
        ...prev,
        messages: upsertCompactDivider(
          prev.messages,
          "compacted",
          COMPACTED_TEXT,
          sessionId,
          { pre: event.pre_tokens, post: event.post_tokens, count: event.messages_summarized },
          event.uuid ? { id: event.uuid } : undefined,
        ),
      };
    }

    case "compaction_prune": {
      // 工具结果裁剪（D6 轻量系统行，live-only 不落盘）：确定性段首次产出的
      // 常规清理提示——居中轻量行，不进压缩分隔线、无 bracket 语义。
      // 一次 run 内微压缩常连发多条，逐条追加会刷屏——与尾部紧邻的 tool_pruned
      // 行合并为单行滚动累计（中间被真实消息 / 分隔线打断则新起一行）。
      const last = prev.messages[prev.messages.length - 1];
      const count = event.count + (last?.notice?.kind === "tool_pruned" ? (last.notice.prune?.count ?? 0) : 0);
      const saved = event.tokens_saved + (last?.notice?.kind === "tool_pruned" ? (last.notice.prune?.tokens ?? 0) : 0);
      const savedText =
        saved >= 1000 ? `${(saved / 1000).toFixed(1).replace(/\.0$/, "")}K` : `${saved}`;
      const text = `已裁剪 ${count} 条超长工具结果 · 约 ${savedText} tokens`;
      if (last?.role === "notice" && last.notice?.kind === "tool_pruned") {
        const messages = prev.messages.slice(0, -1);
        messages.push({ ...last, content: text, notice: { kind: "tool_pruned", text, prune: { count, tokens: saved } } });
        return { ...prev, messages };
      }
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("notice"),
            role: "notice" as const,
            content: text,
            timestamp: new Date().toISOString(),
            sessionId,
            notice: { kind: "tool_pruned", text, prune: { count: event.count, tokens: event.tokens_saved } },
          },
        ],
      };
    }

    case "compaction_end": {
      // 压缩终态（bracket 闭，§6.5）：与 start 无论 outcome 配对发射。轮中自动/
      // 反应式压缩（source ≠ manual）不得打断 isLoading（turn_end / run_end 收尾
      // 统一解锁）；手动压缩由本事件解锁。completed 且带 context 时刷新占用快照
      // （下一轮 usage_updated 以真实提示侧 token 校准）；失败/取消零值占位不刷新。
      const manual = prev.compactionSource === "manual";
      let messages = prev.messages;
      if (event.outcome === "completed") {
        // 零缩减终态无 summary 事件：start 插入的运行卡片未转正（content 仍为
        // 运行文案）→ 就地转成功分隔线防卡片孤儿；summary 已转正（带 token、
        // content 已切终态文案）或无卡片时原样保持。
        const dangling = messages.some(
          (m) =>
            m.role === "notice" &&
            m.notice?.kind === "compact_running" &&
            m.content === COMPACT_RUNNING_TEXT,
        );
        if (dangling) {
          messages = upsertCompactDivider(
            messages,
            "compacted",
            COMPACTED_TEXT,
            sessionId,
            {
              pre: event.pre_compact_tokens,
              post: event.post_compact_tokens,
              count: event.messages_summarized,
            },
          );
        }
      } else {
        // 失败 / 中止分隔线唯一驱动点：引擎已把终态可见 notice 落盘
        // （compact_failed / compaction_cancelled，dsh command/done{error} 对齐），
        // reload 由该 notice 重建同一分隔线。live 端 in-flight 卡片就地转终态，
        // uuid 用事件同源落盘 id（R4 对键）——两侧同 id 收敛，不产生重复分隔线；
        // 无 in-flight 兜底追加。
        messages = upsertCompactDivider(
          messages,
          event.outcome === "cancelled" ? "compaction_cancelled" : "compact_failed",
          event.outcome === "cancelled" ? "压缩已中止" : "历史对话压缩失败",
          sessionId,
          undefined,
          event.uuid ? { id: event.uuid } : undefined,
        );
      }
      return {
        ...prev,
        compacting: false,
        compactionSource: null,
        isLoading: manual ? false : prev.isLoading,
        contextUsage:
          event.outcome === "completed" ? (event.context ?? prev.contextUsage) : prev.contextUsage,
        messages,
      };
    }

    case "turn_context":
      // turn 启动前的上下文注入清单（live-only，历史回读无此事件）：以轻量 notice 追加，
      // groupTurns 将其挂到当前轮次（不打断分组），随 TurnGroup 过程区首位渲染（完成后随过程区折叠）。
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("turnctx"),
            role: "notice" as const,
            content: `上下文注入 · ${event.entries.length} 项`,
            timestamp: new Date().toISOString(),
            sessionId,
            notice: { kind: "turn_context", text: `上下文注入 · ${event.entries.length} 项` },
            turnContext: event.entries,
          },
        ],
      };

    case "provider_retrying": {
      // 模型请求瞬时重试（live-only）：打开中的重试行就地更新进度，无打开行时新建。
      // 渲染层（groupTurns）将其挂入当前轮次过程区，不打断轮次分组。
      const text = `模型请求受限，正在第 ${event.attempt}/${event.max_retries} 次重试`;
      const retry = {
        attempt: event.attempt,
        max_retries: event.max_retries,
        delay_ms: event.delay_ms,
        reason: event.reason,
      };
      const messages = updateMessage(
        prev.messages,
        (m) => m.role === "notice" && m.notice?.kind === RETRY_ROW_OPEN,
        (m) => ({ ...m, content: text, notice: { kind: RETRY_ROW_OPEN, text }, retry }),
      );
      if (messages !== prev.messages) return { ...prev, messages };
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("retry"),
            role: "notice" as const,
            content: text,
            timestamp: new Date().toISOString(),
            sessionId,
            notice: { kind: RETRY_ROW_OPEN, text },
            retry,
          },
        ],
      };
    }

    default:
      return null;
  }
}
