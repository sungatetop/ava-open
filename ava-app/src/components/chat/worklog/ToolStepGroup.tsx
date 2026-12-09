import { memo, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import type { Message } from "../../../types/chat";
import { FILE_TOOL_GROUPS, toolArgPath } from "../../../constants/toolNames";
import { toolGlyph } from "../../../constants/iconTones";
import { fileName } from "../../../utils/artifactExtractor";
import { useSessionArtifactStore } from "../../../store/sessionArtifactStore";
import type { TurnBlock } from "./util";
import { ToolDetail, FileDiffCard, resultHasDiff } from "./ToolDetail";
import { Tooltip } from "../../common/Tooltip";

/** 聚合节点：同族连续文件工具步骤（kind 用于与普通 TurnBlock 区分）。 */
export interface FileGroupNode {
  kind: "file-group";
  family: string;
  messages: Message[];
}

/** 判断工具消息是否可参与文件族聚合：可聚合返回文件路径，否则 null。 */
function groupablePath(message: Message): string | null {
  const meta = FILE_TOOL_GROUPS[message.toolName || ""];
  if (!meta) return null;
  const path = toolArgPath(message.toolArgs);
  return path ? path : null;
}

/** 把块序列中的连续同族文件工具聚合为 FileGroupNode；其余块原样保留。
 *  thinking / 文本 / 其他工具会打断聚合；单条不聚合（渲染层回退普通步骤行）。 */
export function groupFileToolBlocks(items: TurnBlock[]): Array<TurnBlock | FileGroupNode> {
  const out: Array<TurnBlock | FileGroupNode> = [];
  let current: FileGroupNode | null = null;
  for (const b of items) {
    const path = b.kind === "tool" ? groupablePath(b.message) : null;
    if (b.kind === "tool" && path) {
      const family = FILE_TOOL_GROUPS[b.message.toolName || ""].family;
      if (current && current.family === family) {
        current.messages.push(b.message);
      } else {
        current = { kind: "file-group", family, messages: [b.message] };
        out.push(current);
      }
      continue;
    }
    current = null;
    out.push(b);
  }
  return out;
}

/** 组内单项行：示意图标（兼状态色）+ 动词 + 可点击文件名（在 Canvas 打开）。
 *  成功项不提供展开（点击文件名即可查看）；编辑类成功项携带 diff 时卡片内联常显
 *  （不依赖展开态，会话切换后随历史回读直接渲染）；失败项可展开详情诊断。
 *  memo：长会话组内数十行仅变更消息（新对象身份）需重渲染；onToggle 行为恒定
 *  （翻转自身 id，setExpandedId 稳定），自定义比较器有意忽略它。 */
const GroupItemRow = memo(
  function GroupItemRow({
    message,
    expanded,
    onToggle,
  }: {
    message: Message;
    expanded: boolean;
    onToggle: () => void;
  }) {
  const meta = FILE_TOOL_GROUPS[message.toolName || ""];
  const path = toolArgPath(message.toolArgs);
  const expandable = message.toolStatus !== "success";
  const inlineDiff =
    message.toolStatus === "success" &&
    meta?.family === "write" &&
    resultHasDiff(message.content);
  // 行首唯一图标：工具示意 icon + 状态色（成功=中性灰 / 失败=错误红 / 运行中=强调色呼吸）。
  const Glyph = toolGlyph(message.toolName || "");
  const glyphClass =
    message.toolStatus === "success"
      ? "text-[var(--color-text-tertiary)]"
      : message.toolStatus === "error"
        ? "text-[var(--color-error)]"
        : "animate-pulse text-[var(--color-accent)]";

  return (
    <div>
      <div
        onClick={() => expandable && onToggle()}
        className={`flex w-full items-baseline gap-2 rounded-sm px-2 py-0.5 text-left transition-colors hover:bg-[var(--color-bg-hover)] ${
          expanded ? "cursor-default" : expandable ? "cursor-pointer" : "cursor-default"
        }`}
      >
        <span className="flex w-3.5 shrink-0 items-center justify-center">
          <Glyph size={13} className={glyphClass} />
        </span>
        <span className="min-w-0 flex-1 truncate text-[length:var(--wl-step-size)] leading-[1.6]">
          <span className="text-[var(--color-text-secondary)]">{meta?.verb ?? "已处理"} </span>
          <Tooltip content={path} variant="multiline" side="top">
            <span
              onClick={(e) => {
                e.stopPropagation();
                useSessionArtifactStore.getState().openFilePath(path);
              }}
              className="text-[var(--color-text-secondary)] underline decoration-[var(--color-border-strong)] underline-offset-2 transition-colors hover:text-[var(--color-text-primary)]"
            >
              {fileName(path) || path}
            </span>
          </Tooltip>
        </span>
      </div>
      {expanded && (
        <div className="mb-1 ml-[23px]">
          <ToolDetail message={message} />
        </div>
      )}
      {inlineDiff && (
        <div className="mb-1 ml-[23px]">
          <FileDiffCard content={message.content} />
        </div>
      )}
    </div>
  );
  },
  (prev, next) => prev.message === next.message && prev.expanded === next.expanded,
);
GroupItemRow.displayName = "GroupItemRow";

/** 组成员身份逐元素比较：groupFileToolBlocks 每次产生新 FileGroupNode/新数组，
 *  但元素是 store 消息对象（身份稳定）——元素级全等即可判定「内容未变」，组行整体
 *  bail；任一成员被流式事件替换（新对象）或增删时才重渲染。 */
function sameGroupMembers(a: Message[], b: Message[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

/** 同族连续文件工具聚合行（对齐「已读取 N 个文件」样式）：
 *  header 默认折叠仅显计数，展开后逐项「状态 + 动词 + 文件名」；文件名可点击直接在
 *  Canvas 打开；成功项无展开详情（编辑类携带 diff 时卡片内联常显），失败项可展开。 */
export const ToolStepGroup = memo(function ToolStepGroup({ messages }: { messages: Message[] }) {
  const [open, setOpen] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);

  const head = messages[0];
  const meta = FILE_TOOL_GROUPS[head?.toolName || ""] ?? { verb: "已处理", noun: "个文件" };
  const Glyph = toolGlyph(head?.toolName || "");
  const anyRunning = messages.some((m) => m.toolStatus === "running");
  const hasError = messages.some((m) => m.toolStatus === "error");

  // header 单一图标（不叠加状态圆圈）：进行中/失败用示意 icon + 状态色表达，
  // 空闲时回退为展开箭头。
  const headerIcon = anyRunning ? (
    <Glyph size={13} className="animate-pulse text-[var(--color-accent)]" />
  ) : hasError ? (
    <Glyph size={13} className="text-[var(--color-error)]" />
  ) : open ? (
    <ChevronDown size={13} className="text-[var(--color-text-quaternary)]" />
  ) : (
    <ChevronRight size={13} className="text-[var(--color-text-quaternary)]" />
  );

  return (
    <div>
      <div
        onClick={() => setOpen((v) => !v)}
        className="flex w-full cursor-pointer items-baseline gap-2 rounded-sm px-2 py-1 text-left transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        <span className="flex w-3.5 shrink-0 items-center justify-center">{headerIcon}</span>
        <span className="min-w-0 flex-1 text-[length:var(--wl-step-size)] leading-[1.6]">
          <span className="text-[var(--color-text-secondary)]">{meta.verb} </span>
          <span className="text-[var(--color-text-secondary)]">
            {messages.length} {meta.noun}
          </span>
        </span>
        {hasError && <span className="shrink-0 text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">失败</span>}
      </div>

      {open && (
        <div className="mb-1 ml-[26px] flex flex-col">
          {messages.map((m) => (
            <GroupItemRow
              key={m.id}
              message={m}
              expanded={expandedId === m.id}
              onToggle={() => setExpandedId((cur) => (cur === m.id ? null : m.id))}
            />
          ))}
        </div>
      )}
    </div>
  );
}, (prev, next) => sameGroupMembers(prev.messages, next.messages));
ToolStepGroup.displayName = "ToolStepGroup";
