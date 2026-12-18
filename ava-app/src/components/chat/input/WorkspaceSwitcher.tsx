import { useState } from "react";
import { Box, ChevronDown, FolderOpen } from "lucide-react";
import { open } from "@tauri-apps/plugin-dialog";
import { workspacesApi } from "../../../api/workspaces";
import type { Workspace } from "../../../api/workspaces";
import { useChatStore } from "../../../store/chatStore";
import { PopoverPanel } from "../../common/PopoverPanel";
import { Tooltip } from "../../common/Tooltip";

interface WorkspaceSwitcherProps {
  /** 工作空间列表（store 提供，与侧边栏数据源一致）。 */
  workspaces: Workspace[];
  /** 当前工作区（文件候选搜索的工作区根，与文件树数据源一致）。 */
  currentWorkspace: Workspace | null;
  onWorkspaceChange: (ws: Workspace | null) => void;
}

/** 工作空间切换器（触发器 + 列表下拉 + 新建目录）。 */
export function WorkspaceSwitcher({ workspaces, currentWorkspace, onWorkspaceChange }: WorkspaceSwitcherProps) {
  const [workspaceOpen, setWorkspaceOpen] = useState(false);
  // 新建工作空间
  const [createError, setCreateError] = useState<string | null>(null);
  const refreshSessions = useChatStore((s) => s.refreshSessions);

  const handleCreateWorkspace = async () => {
    setCreateError(null);
    // 浏览器模式无 Tauri 壳，plugin-dialog 的 open 依赖 invoke 会裸抛
    // `Cannot read properties of undefined (reading 'invoke')`（UX 报告缺陷⑤）：
    // 提前拦截，给出用户可读指引而非技术异常。
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      setCreateError("目录选择器仅在桌面客户端可用；浏览器端请使用桌面客户端创建工作空间");
      return;
    }
    let selected: string | string[] | null;
    try {
      selected = await open({
        directory: true,
        multiple: false,
        title: "选择工作空间目录",
      });
    } catch (err) {
      setCreateError(err instanceof Error ? err.message : "无法打开目录选择器");
      return;
    }
    const path = Array.isArray(selected) ? selected[0] : selected;
    if (!path) return; // 用户取消

    try {
      const created = await workspacesApi.create(path);
      // 新建后刷新 store 中的工作空间列表，保证侧边栏同步。
      await refreshSessions();
      onWorkspaceChange?.(created);
      setWorkspaceOpen(false);
    } catch (err) {
      const msg = err instanceof Error ? err.message : "创建失败";
      setCreateError(msg);
    }
  };

  return (
    <div className="relative">
      <Tooltip content="切换工作空间" side="top">
        <button
          onClick={() => setWorkspaceOpen((v) => !v)}
          aria-label="切换工作空间"
          className={`input-tool-btn ${workspaceOpen ? "input-tool-btn-active" : ""}`}
        >
          <Box size={14} />
          <span className="input-tool-btn-label input-tool-btn-label-ws">
            {currentWorkspace?.name || "选择工作空间"}
          </span>
          <ChevronDown size={12} />
        </button>
      </Tooltip>
      {workspaceOpen && (
        <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => setWorkspaceOpen(false)} />
      )}
      <PopoverPanel
        open={workspaceOpen}
        dir="up"
        className="absolute left-0 bottom-[calc(100%+6px)] z-[var(--z-dropdown)] w-64 rounded-md bg-[var(--color-bg-panel)] py-1.5 shadow-[var(--shadow-xl)] theme-transition"
      >
        <button
          onClick={() => void handleCreateWorkspace()}
          className="flex w-full items-center gap-2 border-b border-[var(--color-border-default)] px-3 py-2 text-left text-sm text-[var(--color-accent)] transition-colors hover:bg-[var(--color-bg-hover)]"
        >
          <FolderOpen size={14} />
          打开新目录
        </button>
        {createError && (
          <div className="border-b border-[var(--color-border-default)] px-3 py-2 text-xs text-[var(--color-error)]">
            {createError}
          </div>
        )}
        {workspaces.length === 0 && (
          <div className="px-3 py-2 text-sm text-[var(--color-text-tertiary)]">暂无工作空间</div>
        )}
        <div className="max-h-56 overflow-y-auto custom-scrollbar">
          {workspaces.map((w) => (
            <button
              key={w.id}
              onClick={() => {
                onWorkspaceChange(w);
                setWorkspaceOpen(false);
              }}
              className={`flex w-full items-center gap-2 px-3 py-2 text-left text-sm transition-colors ${
                w.id === currentWorkspace?.id
                  ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                  : "text-[var(--color-text-primary)] hover:bg-[var(--color-bg-hover)]"
              }`}
            >
              <span className="truncate">{w.name}</span>
            </button>
          ))}
        </div>
      </PopoverPanel>
    </div>
  );
}
