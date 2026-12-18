// 聊天事件投影：输入 / 快照 / 通知事件族——turn_start、排队插话（input_queued*）、
// 单一投影合并（message_upserted，含 mergeProjectedMessage 落位规则）、messages_state
// 快照、通用 notice、workspace_changes、deliverables_presented、todo_updated。
// 由 chatEventApplier 的 applyChatEvent 按序委托；不归本模块处理的事件返回 null。

import type { Message, TodoItem } from "../../types/chat";
import type { EngineEvent } from "../../types/engine";
import type { MessageDto } from "../../api/sessions";
import { todoSummary } from "../../utils/todoDisplay";
import { toMessage, toMessages, isHiddenNoticeKind } from "../messageProjection";
import { findLastIndex, nextId, noticeToMessage, updateMessage } from "./shared";
import type { ChatRuntimeCtx, ChatRuntimeState } from "./shared";

/** 投影消息合并（单一投影的 live 侧）：MessageDto → Message 后按序落位。
 *
 * 匹配优先级（首个命中即替换，保持既有位置维护时序）：
 * 1. id 精确命中（重连重放 / 快照窗口重叠的幂等路径）；
 * 2. user 行内容命中 → 乐观气泡就地转正（id 回填 uuid，与 turn_start 语义一致）；
 * 3. tool 运行行按 call_id（缺省回退工具名）命中 → 运行行收尾；
 * 4. assistant pending 流式行（delta 折叠产物）→ 就地定稿；
 * 5. 无命中 → notice 按时间戳回插（保持 live 与 reload 分组同构），其余追加。 */
function mergeProjectedMessage(
  prev: ChatRuntimeState,
  dto: MessageDto,
  sessionId: string,
): ChatRuntimeState {
  // 不可见审计 notice 统一经 isHiddenNoticeKind 单点清单过滤（session_start /
  // mode_changed / 队列 journal / 审批审计 / new_context / 观测面），与 reload
  // （toMessages）同构——单一投影 live 侧不得比整表回读多渲染任何审计记录。
  if (dto.role === "notice" && isHiddenNoticeKind(dto.notice?.kind)) {
    return prev;
  }
  const incoming = toMessage(dto);
  const messages = prev.messages;
  const byId = messages.findIndex((m) => m.id === incoming.id);
  if (byId >= 0) {
    return { ...prev, messages: messages.map((m, i) => (i === byId ? incoming : m)) };
  }
  if (incoming.role === "user") {
    // 从后往前：重发同文（用户重发同一句）场景下乐观气泡在末尾，首扫会误中历史同文行
    //（同文历史行在前）。
    const byContent = findLastIndex(messages, (m) =>
      m.role === "user" &&
      m.sessionId === sessionId &&
      m.content === incoming.content &&
      m.steerState === undefined,
    );
    if (byContent >= 0) {
      return { ...prev, messages: messages.map((m, i) => (i === byContent ? incoming : m)) };
    }
  }
  if (incoming.role === "tool" && incoming.toolStatus !== "running") {
    const runningIdx = findLastIndex(messages, (m) =>
      m.role === "tool" &&
      m.toolStatus === "running" &&
      m.sessionId === sessionId &&
      // 双方 call_id 齐备 → 精确配对（并行同名调用）；任一侧缺失（如提问卡
      // 无 call_id、旧事件流）→ 回退工具名。
      (incoming.toolCallId != null && m.toolCallId != null
        ? m.toolCallId === incoming.toolCallId
        : m.toolName === incoming.toolName),
    );
    if (runningIdx >= 0) {
      return { ...prev, messages: messages.map((m, i) => (i === runningIdx ? incoming : m)) };
    }
  }
  if (incoming.role === "assistant") {
    const scratchIdx = findLastIndex(
      messages,
      (m) => m.role === "assistant" && m.pending === true && m.sessionId === sessionId,
    );
    if (scratchIdx >= 0) {
      return { ...prev, messages: messages.map((m, i) => (i === scratchIdx ? incoming : m)) };
    }
  }
  // 无命中 notice 按时间序回插而非盲目 append：投影 timestamp 取自落盘 uuid
  // 毫秒（真实落盘时刻）。run 中止收尾的 interrupted notice 经 WS 到达时，插话
  // 乐观气泡已在数组末尾——append 会把「任务已手动终止」错位到插话气泡之后，
  // groupTurns 按序分组即归入插话开启的新一轮（live 与 reload 双轨不一致）。
  // 回插时跳过末尾尚未转正的乐观 user 气泡（pending 标记，chatStore 发送时打上、
  // 转正路径整体替换清除）：气泡代表即将开启的新输入，而收尾投影属于被中止的
  // 旧 run，永不落在它之后——插入点回到旧轮末尾，与整表回读同构。WS 保序下
  // pending 气泡存在期间到达的 notice 只可能是旧 run 收尾投影（新 run 的 notice
  // 在 turn_start 转正之后才产生），规则不误伤新 run 的运行态行。
  if (incoming.role === "notice") {
    const ts = Date.parse(incoming.timestamp);
    if (!Number.isNaN(ts)) {
      let insertAt = 0;
      for (let i = messages.length - 1; i >= 0; i--) {
        const m = messages[i];
        if (m.role === "user" && m.pending === true) continue;
        const t = Date.parse(m.timestamp);
        if (!Number.isNaN(t) && t <= ts) {
          insertAt = i + 1;
          break;
        }
      }
      const next = [...messages];
      next.splice(insertAt, 0, incoming);
      return { ...prev, messages: next };
    }
  }
  return {
    ...prev,
    messages: [...messages, incoming],
  };
}

export function applyInputEvent(
  prev: ChatRuntimeState,
  event: EngineEvent,
  ctx: ChatRuntimeCtx,
): ChatRuntimeState | null {
  const { sessionId } = ctx;

  switch (event.type) {
    case "turn_start": {
      // 追加用户消息。桌面端 sendMessage 已手动 push，此处去重避免重复；
      // 渠道消息（后端 sessions.send 注入）前端未 push，靠这里补上 user 消息，
      // 否则 groupTurns 因缺 user 消息会把新一轮 assistant 合并进上一轮。
      // goal 自动续跑的新一轮 input 为空字符串，不应追加空白 user 气泡。
      // 去重命中本地 queued 气泡 = 服务端把它当作新回合输入（而非插话注入，前后端
      // busy 判定失同步）：就地转正，避免 pending bar 永久悬挂。
      // R4 血缘对键（RFC A-7 §5 阶段 1）：事件 uuid = user 条目 uuid（R2 同源），
      // 同 id 消息已存在（WS 重连重放 / 刷新恢复窗口）→ 不重复追加；本地乐观
      // 气泡命中内容去重时就地回填 uuid（React key 与 REST 历史回读 id 对齐）；
      // 新追加消息直接以 uuid 为 id。旧边车事件无 uuid → 回退内容去重 + nextId。
      const last = prev.messages[prev.messages.length - 1];
      const alreadyShown =
        last?.role === "user" && last.content === event.input && last.sessionId === sessionId;
      const uuidShown =
        event.uuid != null && prev.messages.some((m) => m.id === event.uuid);
      const shown = alreadyShown || uuidShown;
      const promoted = shown && last.steerState === "queued";
      const reid = (m: Message): Message =>
        event.uuid != null && m.id !== event.uuid ? { ...m, id: event.uuid } : m;
      const messages = promoted
        ? prev.messages.map((m, i) =>
            i === prev.messages.length - 1 ? reid({ ...m, steerState: undefined }) : m,
          )
        : shown
          ? alreadyShown && event.uuid != null
            ? // 内容去重命中的本地乐观气泡回填 uuid（key 与历史条目对齐，刷新后不换 key）。
              prev.messages.map((m, i) => (i === prev.messages.length - 1 ? reid(m) : m))
            : prev.messages
          : event.input === ""
            ? prev.messages
            : [
                ...prev.messages,
                {
                  id: event.uuid ?? nextId("msg"),
                  role: "user" as const,
                  content: event.input,
                  timestamp: new Date().toISOString(),
                  sessionId,
                },
              ];
      return { ...prev, messages, isLoading: true };
    }

    case "input_queued": {
      // 排队消息入队广播（steer 插话 / queue 排队两通道，live-only）。D3 身份统一：
      // 入队 id 服务端生成，send 的 HTTP 响应与广播同 id——本端乐观气泡经响应回填
      // steerItemId，广播按 id 幂等命中即跳过（废除旧的同文本匹配竞态补偿：文本
      // 匹配在重发同文 / 多端同文场景会误绑）。id 未命中 = 其他端 / 渠道端入队
      // （无本地乐观气泡）→ 按服务端 id 补插，转正等 input_injected。
      if (event.id && prev.messages.some((m) => m.steerItemId === event.id)) return prev;
      return {
        ...prev,
        messages: [
          ...prev.messages,
          {
            id: nextId("msg"),
            role: "user" as const,
            content: event.text,
            timestamp: new Date().toISOString(),
            sessionId,
            steerState: "queued" as const,
            steerItemId: event.id,
          },
        ],
      };
    }

    case "input_injected": {
      // 插话已注入下一轮上下文并落盘。落盘 user item 的投影（message_upserted）
      // 恒先于本事件到达（sink emit_projected 先于 InputInjected 同步发射），且
      // mergeProjectedMessage 按落盘序追加在消息流末尾——即注入时刻的正确位置。
      // queued 气泡停留在入队时刻的位置（busy 中入队会被夹在上一轮中间形态里，
      // reload 后按落盘结构重建才正常）——此处移除 queued 气泡收敛为单行投影，
      // 气泡随之「跳」到注入位置，live 与 reload 同构。
      // 旧后端事件不带 id/uuid 时回退同文本匹配定位 queued 气泡。
      const isQueuedBubble = (m: Message) =>
        event.id
          ? m.steerItemId === event.id
          : m.role === "user" && m.steerState === "queued" && m.content === event.text && m.sessionId === sessionId;
      if (!prev.messages.some(isQueuedBubble)) return prev;
      const messages = prev.messages.filter((m) => !isQueuedBubble(m));
      // 防御：投影未先到达（理论上不发生，见上）时按事件载荷补位，保底不丢消息。
      if (event.uuid && !messages.some((m) => m.id === event.uuid)) {
        messages.push({
          id: event.uuid,
          role: "user",
          content: event.text,
          timestamp: new Date().toISOString(),
          sessionId,
        });
      }
      return { ...prev, messages };
    }

    case "input_queued_cancelled": {
      // 待注入插话被取消（本端操作或其他端同步）：移除对应 queued 气泡。
      return {
        ...prev,
        messages: prev.messages.filter((m) => m.steerItemId !== event.id),
      };
    }

    case "input_queued_updated": {
      // 待注入插话文本被编辑（本端操作或其他端同步）：就地更新气泡内容。
      return {
        ...prev,
        messages: prev.messages.map((m) =>
          m.steerItemId === event.id ? { ...m, content: event.text } : m,
        ),
      };
    }

    case "message_upserted":
      // 单一投影 live 侧：终态 item 落盘即经与 reload 同源的 toMessage 投影合并。
      // 终态事件（assistant_message / tool_end / notice 等）随后到达时经
      // uuid 去重 / running 匹配失效自然空转，仅状态与副作用（审批收敛 /
      // fileRevision / isLoading）仍由事件驱动。
      return mergeProjectedMessage(prev, event.message, sessionId);

    case "messages_state": {
      // 投影快照（WS 订阅即发 / 断线重连对齐）。分页窗口语义（P0-1，对标 dsh
      // 尾页窗口快照）：主对话历史分页只保留「尾页窗口 + 已加载更旧历史」，快照
      // 若整体替换会把未加载的更早历史误判为不存在（长会话刷新后「加载更早」
      // 假空的根因）。以窗口游标（ctx.windowCursor）对齐：游标之前的已加载历史
      // 保留，游标起以快照为权威（窗口内消息刷新 + 尾部新增一并覆盖）。本地未
      // 落盘的 queued 插话气泡保留（steering 队列在服务端注入前不进 transcript，
      // 替换会误删）。其余 local-only 状态（pendingApprovals / activeQuestion /
      // isLoading）不在快照范围，保持不变。
      // 游标未设置（Canvas 内嵌聊天全量路径）→ 保持整体替换语义不变；
      // 游标设置但快照未命中（防御）→ 整体替换，由 chatStore.applyEvent 收尾
      // 重置分页游标（见 applyEvent 的 messages_state 后置校验）。
      const preserved = prev.messages.filter(
        (m) => m.steerState === "queued" && m.sessionId === sessionId,
      );
      const snapshot = toMessages(event.messages);
      // 演进 B 尾窗快照（服务端窗口化，WS 升级带 window 参数）：快照自带游标
      // （event.cursor = 窗口最旧消息 uuid）即切窗权威——已加载历史中比游标更旧
      // 的部分保留，游标起（含游标）以快照为权威；分页态由 store 以快照随发
      // cursor/has_more 收敛（见 applyEvent）。游标不在当前列表（空列表 / 防御）
      // → 以快照整体重建窗口。
      if (event.cursor != null) {
        const prevIdx = prev.messages.findIndex((m) => m.id === event.cursor);
        return {
          ...prev,
          messages: [
            ...(prevIdx >= 0
              ? prev.messages.slice(0, prevIdx).filter((m) => m.steerState !== "queued")
              : []),
            ...snapshot,
            ...preserved,
          ],
        };
      }
      const cursor = ctx.windowCursor;
      if (cursor != null) {
        const cursorIdx = snapshot.findIndex((m) => m.id === cursor);
        const prevIdx = prev.messages.findIndex((m) => m.id === cursor);
        if (cursorIdx >= 0 && prevIdx >= 0) {
          // 窗口合并：游标之前的已加载更旧历史原样保留（queued 气泡不会被截留，
          // 见下方过滤）；游标起以快照为权威；queued 气泡按既有约定追加在末尾。
          return {
            ...prev,
            messages: [
              ...prev.messages.slice(0, prevIdx).filter((m) => m.steerState !== "queued"),
              ...snapshot.slice(cursorIdx),
              ...preserved,
            ],
          };
        }
        if (cursorIdx >= 0) {
          // 游标在快照但不在当前列表（防御）：以快照游标起重建窗口，已加载历史
          // 丢弃——游标即新列表首条，下次 loadOlderMessages 可从游标重新续接（自愈）。
          return { ...prev, messages: [...snapshot.slice(cursorIdx), ...preserved] };
        }
      }
      return { ...prev, messages: [...snapshot, ...preserved] };
    }

    case "notice": {
      // `goal_updated`：仅用于刷新 GoalBar（goalChanged 副作用），不追加到消息区。
      // `session_start`：仅后端落盘语义（确保会话文件可加载），前端不展示。
      // `agent_switched`：智能体切换由 chatStore 事件桥处理（状态回显 + toast），不进消息流。
      // `mode_changed`：模式两轴变更由 chatStore 事件桥处理（modeStore 回显），不进消息流。
      if (
        event.kind === "goal_updated" ||
        event.kind === "session_start" ||
        event.kind === "agent_switched" ||
        event.kind === "mode_changed"
      ) {
        return prev;
      }
      // 压缩族 notice 广播已退役（§6.5）：bracket（compaction_start / compaction_end）
      // 仅落盘隐藏审计，compacted 仅落盘投影（message_upserted），live 均不经本事件表达。
      // 整窗切换（NewContext）不再产生可见 notice：对模型而言它只是管理自身
      // 上下文的工具，UI 表达即工具卡片；后端落盘的 new_context notice 仅作
      // 重启边界恢复的隐藏审计记录（历史回读经 isHiddenNoticeKind 过滤）。
      // 其余系统通知（指令注入 / project_rule 等）：统一经 noticeToMessage 生成
      // （与历史回读同构）。R4 血缘对键：uuid 命中（重连重放 / 刷新恢复窗口）→
      // 跳过；新消息以 uuid 为 id（overrides 贯通，§8.4 阶段 1 缩水版），旧边车无
      // uuid 回退 nextId。
      if (event.uuid != null && prev.messages.some((m) => m.id === event.uuid)) return prev;
      return {
        ...prev,
        messages: [
          ...prev.messages,
          noticeToMessage(event.kind, event.text, sessionId, event.uuid ? { id: event.uuid } : undefined),
        ],
      };
    }

    case "workspace_changes": {
      // 本轮改动文件就绪（live-only）：turn_uuid → seq 登记进独立血缘表，
      // 轮尾 ChangedFilesCard 按需拉取摘要与 diff。emit 晚于 turn_end 到达属正常时序。
      if (prev.changesByTurn[event.turn_uuid] === event.seq) return prev;
      return {
        ...prev,
        changesByTurn: { ...prev.changesByTurn, [event.turn_uuid]: event.seq },
      };
    }

    case "deliverables_presented": {
      // 本轮交付宣告（live-only）：坐标追加登记，同路径重复宣告以最新为准
      //（对齐 dsh presentedForClosing 的 first-seen path 去重语义）。
      const cur = prev.turnDeliverables[event.turn_uuid] ?? { presented: [] };
      const presented = [...cur.presented];
      for (const file of event.files) {
        const at = presented.findIndex((f) => f.path === file.path);
        if (at >= 0) presented[at] = file;
        else presented.push(file);
      }
      return {
        ...prev,
        turnDeliverables: {
          ...prev.turnDeliverables,
          [event.turn_uuid]: { ...cur, presented },
        },
      };
    }

    case "todo_updated": {
      const todos = (event.todos as TodoItem[]) ?? [];
      // 更新最近一条 TodoWrite 工具消息（从后往前），避免复用旧轮次的首条消息
      // 导致状态错乱；若不存在（如历史回读无工具消息）则追加一条作为轮内一步。
      // 摘要短语经 todoSummary 生成（与 toMessage 历史回读共用，R#8）。
      const hasTodo = prev.messages.some((m) => m.role === "tool" && m.toolName === "TodoWrite");
      const messages = hasTodo
        ? updateMessage(
            prev.messages,
            (m) => m.role === "tool" && m.toolName === "TodoWrite",
            (m) => ({
              ...m,
              content: todoSummary(todos),
              toolStatus: "success",
            }),
          )
        : [
            ...prev.messages,
            {
              id: nextId("todo"),
              role: "tool",
              content: todoSummary(todos),
              timestamp: new Date().toISOString(),
              sessionId,
              toolName: "TodoWrite",
              toolStatus: "success",
            } as Message,
          ];
      return { ...prev, messages, todos };
    }

    default:
      return null;
  }
}
