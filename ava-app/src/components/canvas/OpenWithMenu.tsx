// 统一的「打开」外部程序控件（对齐参考稿：打开按钮 + 关联应用下拉菜单）。
// 文件工具栏与全屏预览浮层共用，菜单三段：系统关联应用（懒加载）→ 默认程序 →
// 文件资源管理器（常驻，经 server reveal 端点，三平台均可用）；
// 旧版边车无端点或列表为空时，主按钮退化为直接用系统默认程序打开。
import { useEffect, useRef, useState } from "react";
import { openPath } from "@tauri-apps/plugin-opener";
import { AppWindow, ChevronDown, FolderOpen, SquareArrowOutUpRight } from "lucide-react";
import { filesApi, type FileApplication } from "../../api/files";
import { Tooltip } from "../common/Tooltip";
import { PopoverPanel } from "../common/PopoverPanel";
import { apiErrorMessage } from "../../api/client";
import { useToastStore } from "../../store/toastStore";

/** Tauri 桌面端检测（仅用于「默认程序」的 openPath 快路径分支）。 */
const IS_TAURI = typeof window !== "undefined" && window.__TAURI_INTERNALS__ !== undefined;

/** 本地文件路径解析：绝对路径直接用，相对路径锚定工作区根（避免按进程 CWD 漂移、
 *  Windows 桌面端拼 `./` 前缀得到「./C:\...」非法路径 os error 123）。 */
function resolveLocalTarget(filePath: string, workspacePath?: string): string {
  const isAbs = /^[a-zA-Z]:[\\/]/.test(filePath) || filePath.startsWith("\\\\") || filePath.startsWith("/");
  const sep = (workspacePath || filePath).includes("\\") ? "\\" : "/";
  return isAbs
    ? filePath
    : workspacePath
      ? `${workspacePath.replace(/[\\/]+$/, "")}${sep}${filePath.replace(/\//g, sep)}`
      : filePath;
}

/** 在系统文件管理器中定位文件：统一经 server 端点（Tauri/web 行为一致，三平台均可用）。 */
async function revealContainingFolder(filePath: string, workspacePath?: string): Promise<void> {
  try {
    await filesApi.reveal(filePath, workspacePath);
  } catch (e) {
    useToastStore.getState().addToast("error", "无法打开文件资源管理器", apiErrorMessage(e));
  }
}

/** 用系统默认程序打开文件：桌面端走 Tauri openPath 快路径，浏览器端经 server 端点。 */
async function openWithSystemDefault(filePath: string, workspacePath?: string): Promise<void> {
  if (IS_TAURI) {
    try {
      await openPath(resolveLocalTarget(filePath, workspacePath));
    } catch {
      useToastStore.getState().addToast("error", "无法打开", "系统没有关联该文件类型的默认程序。");
    }
    return;
  }
  try {
    await filesApi.openWith(filePath, undefined, workspacePath);
  } catch (e) {
    useToastStore.getState().addToast("error", "无法打开", apiErrorMessage(e));
  }
}

/** 旧版边车无 /v1/files/applications 端点（请求失败）时全局记住结论：
 *  后续打开按钮不再渲染下拉箭头，点击直接用系统默认程序打开。 */
let applicationsEndpointUnavailable = false;

/** 菜单项样式（对齐 dsh Menu dense：min-height 30 / 字号 13 / gap 6 / 容器 4px 内边距 + 圆角项）。 */
const MENU_ITEM =
  "flex w-full min-h-[30px] items-center gap-1.5 rounded-sm px-2 py-1 text-left text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]";

interface OpenWithButtonProps {
  /** 本地文件路径（相对工作区根或绝对路径）。 */
  filePath: string;
  /** 工作区根路径（相对路径锚定 + server 端点透传）。 */
  workspacePath?: string;
  /** toolbar=文件工具栏（「打开」+ 箭头）；overlay=全屏浮层（深色底 icon-only）。 */
  variant?: "toolbar" | "overlay";
}

/** 统一的「打开」外部程序按钮 + 关联应用下拉菜单。 */
export function OpenWithButton({ filePath, workspacePath, variant = "toolbar" }: OpenWithButtonProps) {
  const [menuOpen, setMenuOpen] = useState(false);
  // 「打开方式」菜单：关联应用列表懒加载，null=未加载。
  const [apps, setApps] = useState<FileApplication[] | null>(null);
  const [appsDefault, setAppsDefault] = useState<string | null>(null);
  const [appsLoading, setAppsLoading] = useState(false);
  const [appsUnavailable, setAppsUnavailable] = useState(applicationsEndpointUnavailable);
  const [menuPos, setMenuPos] = useState<{ x: number; y: number } | null>(null);
  const buttonRef = useRef<HTMLButtonElement | null>(null);

  // 点击菜单外区域关闭下拉（对齐 FileTree 右键菜单）。
  useEffect(() => {
    if (!menuOpen) return;
    const close = () => setMenuOpen(false);
    window.addEventListener("click", close);
    return () => window.removeEventListener("click", close);
  }, [menuOpen]);

  /** 下拉懒加载应用列表：空列表/请求失败时静默退化为直接默认打开（隐藏箭头）。 */
  const loadApplications = async () => {
    if (apps || appsLoading) return;
    setAppsLoading(true);
    try {
      const res = await filesApi.listApplications(filePath, workspacePath);
      setApps(res.applications);
      setAppsDefault(res.default);
      if (res.applications.length === 0) setAppsUnavailable(true);
    } catch {
      applicationsEndpointUnavailable = true;
      setAppsUnavailable(true);
      setMenuOpen(false);
    } finally {
      setAppsLoading(false);
    }
  };

  const toggleMenu = () => {
    if (menuOpen) {
      setMenuOpen(false);
      return;
    }
    const rect = buttonRef.current?.getBoundingClientRect();
    if (rect) setMenuPos({ x: rect.right, y: rect.bottom + 4 });
    setMenuOpen(true);
    void loadApplications();
  };

  /** 用下拉中选定的关联应用打开（server 端按当前关联列表校验，失效时 toast 提示）。 */
  const openWithApplication = async (applicationId: string) => {
    setMenuOpen(false);
    try {
      await filesApi.openWith(filePath, applicationId, workspacePath);
    } catch (e) {
      useToastStore.getState().addToast("error", "无法打开", apiErrorMessage(e));
    }
  };

  const onTrigger = () => {
    // 不可用（空列表/旧边车）：退化为直接系统默认打开。
    if (appsUnavailable) {
      void openWithSystemDefault(filePath, workspacePath);
      return;
    }
    toggleMenu();
  };

  const isToolbar = variant === "toolbar";

  const trigger = (
    <button
      ref={buttonRef}
      type="button"
      onClick={(e) => {
        // 阻断冒泡：全屏浮层 backdrop 点击会关闭浮层，按钮点击不应触发。
        e.stopPropagation();
        onTrigger();
      }}
      aria-label="在外部打开"
      className={
        isToolbar
          ? `flex h-7 items-center gap-1.5 rounded-md px-2 text-12 transition-colors ${
              appsUnavailable
                ? "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                : menuOpen
                  ? "bg-[var(--color-bg-active)] text-[var(--color-text-primary)]"
                  : "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            }`
          : "grid h-9 w-9 place-items-center rounded-sm bg-white/10 text-white transition-colors hover:bg-white/20"
      }
    >
      {isToolbar ? (
        <>
          <SquareArrowOutUpRight size={14} />
          <span>打开</span>
          {!appsUnavailable && (
            <ChevronDown size={12} className={`transition-transform ${menuOpen ? "rotate-180" : ""}`} />
          )}
        </>
      ) : (
        <SquareArrowOutUpRight size={18} />
      )}
    </button>
  );

  // toolbar 带文字「打开」自解释，无需提示；overlay 纯图标才用 Tooltip。
  return (
    <>
      {isToolbar ? trigger : <Tooltip content="在外部打开" side="bottom">{trigger}</Tooltip>}

      {/* 「在外部打开」下拉：显隐走 PopoverPanel（dir="down"），与其它下拉同款 spring 进场。 */}
      <PopoverPanel
        open={menuOpen}
        dir="down"
        className="fixed z-[var(--z-context-menu)] w-56 rounded-md bg-[var(--color-bg-panel)] p-1 shadow-[var(--shadow-xl)] theme-transition"
        style={{ right: Math.max(8, window.innerWidth - (menuPos?.x ?? 0)), top: menuPos?.y ?? 0 }}
      >
        <div onClick={(e) => e.stopPropagation()}>
          {appsLoading || apps === null ? (
            <div className="px-2 py-2 text-13 text-[var(--color-text-tertiary)]">正在获取关联应用…</div>
          ) : (
            <>
              {/* 该类型未设置系统默认关联（如 .js/.py 等脚本）：说明行避免「谁都是候选、谁是默认」的困惑。 */}
              {apps.length > 0 && !appsDefault && (
                <div className="px-2 py-1 text-11 text-[var(--color-text-quaternary)]">
                  该文件类型未设置系统默认程序
                </div>
              )}
              {apps.map((app) => (
                <Tooltip key={app.id} content={app.id} side="right" wrapperClassName="block">
                  <button
                    className={MENU_ITEM}
                    onClick={() => void openWithApplication(app.id)}
                  >
                    {app.icon ? (
                      <img
                        src={app.icon}
                        alt=""
                        className="h-4 w-4 shrink-0 rounded-xs"
                        draggable={false}
                      />
                    ) : (
                      <AppWindow size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
                    )}
                    <span className="truncate">{app.name}</span>
                    {app.id === appsDefault && (
                      <span className="ml-auto shrink-0 text-11 text-[var(--color-text-quaternary)]">默认</span>
                    )}
                  </button>
                </Tooltip>
              ))}
              <div className="my-1 h-px bg-[var(--color-border-default)]" />
              <button
                className={MENU_ITEM}
                onClick={() => {
                  setMenuOpen(false);
                  void openWithSystemDefault(filePath, workspacePath);
                }}
              >
                <AppWindow size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
                默认程序
              </button>
              <button
                className={MENU_ITEM}
                onClick={() => {
                  setMenuOpen(false);
                  void revealContainingFolder(filePath, workspacePath);
                }}
              >
                <FolderOpen size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
                文件资源管理器
              </button>
            </>
          )}
        </div>
      </PopoverPanel>
    </>
  );
}
