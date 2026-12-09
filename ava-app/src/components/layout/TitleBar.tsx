// 自定义标题栏：decorations 关闭后提供窗口拖拽区与窗口控制按钮（最小化 / 最大化-还原 / 关闭），
// 左侧预留自定义按钮插槽（children）。浏览器验证环境（无 Tauri）仅渲染拖拽条，不渲染窗口控制。

import { ReactNode, useEffect, useState } from "react";
import { ButlerAvatar } from "../butler/ButlerAvatar";
import { Minus, PanelLeftClose, PanelLeftOpen, Settings, Square, X } from "lucide-react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { requestWindowClose } from "../../hooks/useCloseConfirmation";
import { Tooltip } from "../common/Tooltip";
import { MAIN_AGENT_AVATAR } from "../../constants/agentAvatars";

function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

// 模块级解析一次；浏览器环境为 undefined，窗口控制不渲染
const appWindow = inTauri() ? getCurrentWebviewWindow() : undefined;

/** 唤出总管家悬浮窗（label=butler 静态声明、启动隐藏）：show + 聚焦。 */
async function showButlerWindow(): Promise<void> {
  const { WebviewWindow } = await import("@tauri-apps/api/webviewWindow");
  const butler = await WebviewWindow.getByLabel("butler");
  if (!butler) return;
  await butler.show();
  await butler.setFocus();
}

/** 还原图标（两枚错位方块），lucide 无对应图标，内联绘制（描边与 lucide 默认 2 对齐）。 */
function RestoreIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 12 12" aria-hidden="true">
      <rect x="3.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" strokeWidth="1.6" />
      <rect
        x="1.5"
        y="3.5"
        width="7"
        height="7"
        fill="var(--color-bg-app)"
        stroke="currentColor"
        strokeWidth="1.6"
      />
    </svg>
  );
}

function WindowButton({
  label,
  danger,
  onClick,
  children,
}: {
  label: string;
  danger?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <Tooltip content={label} side="bottom" wrapperClassName="flex items-stretch">
      <button
        type="button"
        aria-label={label}
        onClick={onClick}
        className={
          danger
            ? "flex w-11 items-center justify-center text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-danger)] hover:text-[var(--color-text-on-accent)]"
            : "flex w-11 items-center justify-center text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
        }
      >
        {children}
      </button>
    </Tooltip>
  );
}

export function TitleBar({
  children,
  isSidebarCollapsed = false,
  onToggleSidebar,
  onOpenSettings,
}: {
  children?: ReactNode;
  /** 侧边栏是否收起（收起后图标变为「展开」）。 */
  isSidebarCollapsed?: boolean;
  /** 侧边栏折叠开关；未登录（无侧边栏）时不传，按不渲染处理。 */
  onToggleSidebar?: () => void;
  /** 设置入口；未登录时不传，按不渲染处理。 */
  onOpenSettings?: () => void;
}) {
  const [maximized, setMaximized] = useState(false);

  // 跟随 resize 事件同步最大化状态（双击标题栏 / 贴边分屏同样触发 resize）
  useEffect(() => {
    if (!appWindow) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void appWindow
      .isMaximized()
      .then((v) => {
        if (!cancelled) setMaximized(v);
      })
      .catch(() => {});

    void appWindow
      .onResized(() => {
        void appWindow
          .isMaximized()
          .then((v) => {
            if (!cancelled) setMaximized(v);
          })
          .catch(() => {});
      })
      .then((un) => {
        if (cancelled) un();
        else unlisten = un;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  return (
    <header
      data-tauri-drag-region
      className="relative z-50 flex h-10 shrink-0 select-none items-stretch justify-between bg-[var(--color-bg-app)]"
    >
      <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center gap-2 pl-2.5">
        {/* 侧边栏折叠：全局唯一入口（各视图头部不再重复提供） */}
        {onToggleSidebar ? (
          <Tooltip content={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"} side="bottom">
            <button
              type="button"
              aria-label={isSidebarCollapsed ? "展开侧边栏" : "收起侧边栏"}
              onClick={onToggleSidebar}
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sm text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              {isSidebarCollapsed ? (
                <PanelLeftOpen size={16} />
              ) : (
                <PanelLeftClose size={16} />
              )}
            </button>
          </Tooltip>
        ) : null}
        <img
          src={MAIN_AGENT_AVATAR}
          alt=""
          className="pointer-events-none ml-0.5 size-[18px] rounded-sm object-cover"
        />
        <span data-tauri-drag-region className="text-12 text-[var(--color-text-secondary)]">
          Ava
        </span>
        {appWindow && (
          <Tooltip content="管家（系统悬浮窗）" side="bottom">
            <button
              type="button"
              aria-label="管家"
              onClick={() => void showButlerWindow()}
              className="ml-1 flex h-7 items-center gap-1 rounded-sm px-1.5 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <ButlerAvatar
                className="size-[18px]"
                iconClassName="size-2.5 text-[var(--color-text-on-accent)]"
              />
              <span className="text-12">管家</span>
            </button>
          </Tooltip>
        )}
        {children}
        {onOpenSettings ? (
          <Tooltip content="设置" side="bottom">
            <button
              type="button"
              aria-label="设置"
              onClick={onOpenSettings}
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sm text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              <Settings size={16} />
            </button>
          </Tooltip>
        ) : null}
      </div>
      {appWindow && (
        <div className="flex items-stretch">
          <WindowButton label="最小化" onClick={() => void appWindow.minimize()}>
            <Minus size={16} />
          </WindowButton>
          <WindowButton
            label={maximized ? "还原" : "最大化"}
            onClick={() => void appWindow.toggleMaximize()}
          >
            {maximized ? <RestoreIcon /> : <Square size={14} />}
          </WindowButton>
          {/* 关闭走统一确认入口（最小化到托盘 / 退出），不直接 close */}
          <WindowButton label="关闭" danger onClick={() => requestWindowClose()}>
            <X size={16} />
          </WindowButton>
        </div>
      )}
    </header>
  );
}
