// 本轮交付卡片：只显示 Present 工具显式交付的结果（对齐 dsh：文件编辑不进 tail 卡片，
// 保持为过程区的普通工具行）。行集 = live deliverables 事件 ∪ Present 工具结果重放推导
//（已在调用方合并），每行按路径启发式构造 artifact 以走 Canvas 应用内预览。
import { useState } from "react";
import { Package } from "lucide-react";
import { openPath } from "@tauri-apps/plugin-opener";
import { useSessionArtifactStore } from "../../store/sessionArtifactStore";
import { sessionArtifactFromPath, fileName } from "../../utils/artifactExtractor";
import { useToastStore } from "../../store/toastStore";
import { isFilePathAllowed, toastPathBlocked } from "../../store/sessionArtifactStore";
import type { PresentedFileRef } from "../../types/deliverables";
import { typeAccent, typeIcons } from "./artifactVisual";
import { Tooltip } from "../common/Tooltip";
import type { SessionArtifact } from "../../utils/artifactExtractor";

/** 交付行渲染模型：Present 坐标 + 按路径推导的 artifact（打开用）。 */
interface DeliverableRow {
  path: string;
  display: string;
  description?: string;
  artifact?: SessionArtifact;
}

function toRows(presented: PresentedFileRef[]): DeliverableRow[] {
  return presented.map((file) => ({
    path: file.path,
    display: file.display || fileName(file.path),
    description: file.description,
    artifact: sessionArtifactFromPath(file.path) ?? undefined,
  }));
}

/** 本轮交付卡片（轮结束呈现，空集自行隐藏）。 */
export function DeliverablesCard({ presented }: { presented: PresentedFileRef[] }) {
  const rows = toRows(presented);
  const [opening, setOpening] = useState<string | null>(null);
  const openArtifact = useSessionArtifactStore((s) => s.openArtifact);
  const openFilePath = useSessionArtifactStore((s) => s.openFilePath);
  const addToast = useToastStore((s) => s.addToast);

  if (rows.length === 0) return null;

  // 整行点击打开：Canvas 可渲染的类型（文本/图片/音视频/PDF/Office 等）一律走应用内预览；
  // 未知类型（type=file）与浏览器端无法应用内预览的场景回退系统默认程序。
  const open = async (row: DeliverableRow) => {
    if (opening) return;
    // 越界拦截（UX 报告缺陷 ①-B）：openPath 直调系统程序不经过 Canvas 校验，
    // 与 openArtifact/openFilePath 同口径先判归属。
    if (!isFilePathAllowed(row.path)) {
      toastPathBlocked(row.display);
      return;
    }
    setOpening(row.path);
    try {
      if (row.artifact) {
        openArtifact(row.artifact);
      } else {
        const artifact = sessionArtifactFromPath(row.path);
        if (artifact && artifact.type !== "file") {
          openFilePath(row.path);
        } else {
          await openPath(row.path);
          addToast("success", "已打开交付文件", row.display);
        }
      }
    } catch {
      // 浏览器端（非 Tauri）无法调用 openPath，回退展示路径。
      addToast("info", "交付文件", row.path);
    } finally {
      setOpening(null);
    }
  };

  return (
    <div className="mt-2 p-2.5 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]/60 theme-transition">
      {/* 头部：标题 + 数量徽章 */}
      <div className="flex items-center gap-2 px-0.5 pb-2">
        <span className="grid h-6 w-6 place-items-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
          <Package size={14} />
        </span>
        <span className="text-[length:var(--wl-meta-size)] tracking-wide text-[var(--color-text-secondary)]">
          本轮交付
        </span>
        <span className="px-1.5 py-0.5 rounded bg-[var(--color-accent-subtle)] text-[var(--color-accent)] text-[length:var(--wl-meta-size)]">
          {rows.length}
        </span>
      </div>

      {/* 交付行列表 */}
      <div className="flex flex-col">
        {rows.map((row) => (
          <DeliverableLine key={row.path} row={row} onOpen={() => void open(row)} />
        ))}
      </div>
    </div>
  );
}

/** 交付行：整行点击即打开（Canvas 内嵌预览 / 系统程序），无需行尾「打开」按钮与「交付」标记。 */
function DeliverableLine({
  row,
  onOpen,
}: {
  row: DeliverableRow;
  onOpen: () => void;
}) {
  return (
    <div className="flex items-center gap-1.5 px-1 py-1 rounded-md transition-colors hover:bg-[var(--color-bg-hover)]">
      <Tooltip content={row.path} variant="multiline" side="top" wrapperClassName="flex flex-1 min-w-0">
        <button type="button" onClick={onOpen} className="flex w-full min-w-0 items-center gap-1.5 text-left">
          <RowVisual row={row} />
          <span className="shrink-0 text-[length:var(--wl-meta-size)] text-[var(--color-text-secondary)]">
            {row.display}
          </span>
          {row.description && (
            <span className="flex-1 min-w-0 truncate text-[length:var(--wl-meta-size)] text-[var(--color-text-tertiary)]">
              {row.description}
            </span>
          )}
        </button>
      </Tooltip>
    </div>
  );
}

/** 行首视觉：有产物用类型图标，否则通用文件图标。 */
function RowVisual({ row }: { row: DeliverableRow }) {
  const artifact = row.artifact;
  if (!artifact) {
    return <span className="grid h-6 w-6 shrink-0 place-items-center rounded-md bg-[var(--tone-blue-subtle)] text-[var(--tone-blue)]">{typeIcons.file}</span>;
  }
  return (
    <span
      className={`grid h-6 w-6 shrink-0 place-items-center rounded-md ${
        typeAccent[artifact.type] || typeAccent.file
      }`}
    >
      {typeIcons[artifact.type] || typeIcons.file}
    </span>
  );
}
