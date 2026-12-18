// 文件树：工作区目录导航（树形展开视图）。
// 点击目录在原地展开/折叠（子级懒加载），点击文件打开（双击新开标签）；
// 支持新建文件/文件夹、重命名、删除、刷新（右键菜单）与内联命名输入、搜索过滤（作用于已加载节点）。
import { useEffect, useState, useCallback, useRef, Fragment, type ReactNode } from "react";
import {
  ChevronRight, ChevronDown, Folder, FolderOpen, FilePlus, FolderPlus, Pencil, Trash2, RefreshCw, Plus, Search, X,
} from "lucide-react";
import { filesApi, FileEntry } from "../../api/files";
import { fileTypeIcon, fileTypeTone, toneClass } from "../../constants/iconTones";
import { Modal } from "../common/Modal";
import { PopoverPanel } from "../common/PopoverPanel";
import { Tooltip } from "../common/Tooltip";

interface FileTreeProps {
  /** 工作区根路径（空串=根目录） */
  rootPath: string;
  /** 打开文件回调 */
  onOpenFile: (path: string, name: string) => void;
  /** 在新标签打开文件回调（双击触发） */
  onOpenFileInNewTab: (path: string, name: string) => void;
  /** 变更令牌：外部 +1 触发重新加载 */
  refreshToken?: number;
}

interface Entry {
  entry: FileEntry;
  /** 相对路径（相对工作区根） */
  path: string;
}

interface MenuState {
  x: number;
  y: number;
  target: Entry | null; // null 表示根目录空白处/header
}

const MENU_ITEM =
  "flex w-full items-center gap-2 px-3 py-1.5 text-left text-12 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]";

/** 目录子级缓存：key 为相对目录路径（空串=根目录）。 */
type ChildrenMap = Record<string, Entry[]>;

/** 文件图标类名：按扩展名着色（VSCode Material 风格的克制版，md/txt 等保持灰阶）。 */
const fileIconClass = (name: string) => toneClass(fileTypeTone(name)).icon;

/** 文件类型图标：按扩展名区分字形（代码/配置/图片/表格/压缩包等），并配套语义色调。 */
function FileTypeIcon({ name, size = 14 }: { name: string; size?: number }) {
  const Icon = fileTypeIcon(name);
  return <Icon size={size} className={`shrink-0 ${fileIconClass(name)}`} />;
}

/** 行内缩进：按树深度递增。 */
const indentOf = (depth: number) => ({ paddingLeft: 6 + depth * 12 });

export function FileTree({ rootPath, onOpenFile, onOpenFileInNewTab, refreshToken = 0 }: FileTreeProps) {
  /** 已加载目录的子级缓存（空串=根目录） */
  const [childrenMap, setChildrenMap] = useState<ChildrenMap>({});
  /** 已展开目录集合 */
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  /** 正在加载子级的目录集合 */
  const [loadingDirs, setLoadingDirs] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [creating, setCreating] = useState<{ parentPath: string; kind: "file" | "folder" } | null>(null);
  const [createName, setCreateName] = useState("");
  const [renaming, setRenaming] = useState<{ path: string; name: string } | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  /** 待删除条目（统一 Modal 确认；原生 window.confirm 在 Tauri WebView2 中被抑制会导致未确认即删除） */
  const [deleting, setDeleting] = useState<Entry | null>(null);
  const [deletingBusy, setDeletingBusy] = useState(false);

  // 展开集合的最新值镜像（供刷新等副作用读取，避免额外依赖）。
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;

  const dirLabel = rootPath.split(/[\\/]/).filter(Boolean).pop() || "工作区";

  /** 加载指定目录的子级并写入缓存；非根目录失败时视为目录已失效，自动折叠并清除。 */
  const loadChildren = useCallback(
    async (relPath: string) => {
      setLoadingDirs((prev) => new Set(prev).add(relPath));
      try {
        const res = await filesApi.list(relPath, rootPath);
        setChildrenMap((prev) => ({
          ...prev,
          [relPath]: res.entries.map((e) => ({ entry: e, path: relPath ? `${relPath}/${e.name}` : e.name })),
        }));
      } catch (e) {
        if (relPath === "") {
          setError(String(e));
        } else {
          setExpanded((prev) => {
            const next = new Set(prev);
            next.delete(relPath);
            return next;
          });
          setChildrenMap((prev) => {
            const next = { ...prev };
            delete next[relPath];
            return next;
          });
        }
      } finally {
        setLoadingDirs((prev) => {
          const next = new Set(prev);
          next.delete(relPath);
          return next;
        });
      }
    },
    [rootPath],
  );

  // 根路径变化：重置树并加载根目录。
  useEffect(() => {
    setChildrenMap({});
    setExpanded(new Set());
    setError(null);
    void loadChildren("");
  }, [rootPath, loadChildren]);

  // 变更令牌（Agent 文件变更等）：保留展开状态，重载根目录与所有已展开目录。
  useEffect(() => {
    if (refreshToken === 0) return;
    void loadChildren("");
    expandedRef.current.forEach((p) => void loadChildren(p));
  }, [refreshToken, loadChildren]);

  // 点击空白处关闭右键菜单
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    window.addEventListener("click", close);
    window.addEventListener("contextmenu", close);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("contextmenu", close);
    };
  }, [menu]);

  // 双击计时器：双击（新标签打开）时取消待执行的单击（替换打开）。
  const dblClickTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  // 卸载时取消挂起的单击打开：文件树随 isTreeOpen 条件挂载/卸载，
  // 若单击后 250ms 内树被隐藏或视图切换，定时器仍会触发 onOpenFile，导致文件在意外的时机/位置被打开。
  useEffect(() => {
    return () => {
      if (dblClickTimer.current) {
        clearTimeout(dblClickTimer.current);
        dblClickTimer.current = null;
      }
    };
  }, []);

  const toggleDir = (item: Entry) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(item.path)) next.delete(item.path);
      else next.add(item.path);
      return next;
    });
    if (!childrenMap[item.path]) void loadChildren(item.path);
  };

  const handleEntryClick = (item: Entry) => {
    if (item.entry.type === "directory") {
      toggleDir(item);
      return;
    }
    // 延时执行单击，等待可能的双击到来并取消本次打开。
    if (dblClickTimer.current) clearTimeout(dblClickTimer.current);
    dblClickTimer.current = setTimeout(() => {
      dblClickTimer.current = null;
      onOpenFile(item.path, item.entry.name);
    }, 250);
  };

  const handleEntryDoubleClick = (item: Entry) => {
    if (item.entry.type === "directory") return;
    if (dblClickTimer.current) {
      clearTimeout(dblClickTimer.current);
      dblClickTimer.current = null;
    }
    onOpenFileInNewTab(item.path, item.entry.name);
  };

  const openMenu = (e: React.MouseEvent, target: Entry | null) => {
    e.preventDefault();
    e.stopPropagation();
    setMenu({ x: e.clientX, y: e.clientY, target });
  };

  // 刷新：重载根目录与所有已展开目录（保留展开状态）。
  const refresh = useCallback(() => {
    setMenu(null);
    void loadChildren("");
    expandedRef.current.forEach((p) => void loadChildren(p));
  }, [loadChildren]);

  // 右键菜单「新建」的父目录：目录条目→其内部；文件条目→其所在目录；空白→根目录。
  const createParentFor = (target: Entry | null): string => {
    if (!target) return "";
    if (target.entry.type === "directory") return target.path;
    const idx = target.path.lastIndexOf("/");
    return idx === -1 ? "" : target.path.slice(0, idx);
  };

  const startCreate = (parentPath: string, kind: "file" | "folder") => {
    setCreating({ parentPath, kind });
    setCreateName("");
    setMenu(null);
    // 在子目录内新建时自动展开该目录（子级未加载则先加载）。
    if (parentPath) {
      setExpanded((prev) => new Set(prev).add(parentPath));
      if (!childrenMap[parentPath]) void loadChildren(parentPath);
    }
  };

  const confirmCreate = async () => {
    const name = createName.trim();
    if (!name || !creating) return;
    const fullPath = creating.parentPath ? `${creating.parentPath}/${name}` : name;
    try {
      if (creating.kind === "folder") {
        await filesApi.mkdir(fullPath, rootPath);
      } else {
        await filesApi.write(fullPath, "", rootPath);
      }
      const parent = creating.parentPath;
      setCreating(null);
      void loadChildren(parent);
    } catch (e) {
      setError(String(e));
      setCreating(null);
    }
  };

  const startRename = (item: Entry) => {
    setRenaming({ path: item.path, name: item.entry.name });
    setRenameValue(item.entry.name);
    setMenu(null);
  };

  const confirmRename = async () => {
    const name = renameValue.trim();
    if (!name || !renaming) return;
    const parent = renaming.path.includes("/")
      ? renaming.path.slice(0, renaming.path.lastIndexOf("/"))
      : "";
    const newPath = parent ? `${parent}/${name}` : name;
    try {
      await filesApi.rename(renaming.path, newPath, rootPath);
      setRenaming(null);
      void loadChildren(parent);
    } catch (e) {
      setError(String(e));
      setRenaming(null);
    }
  };

  /** 删除目录后清理其子树的展开状态与缓存。 */
  const pruneSubtree = (dirPath: string) => {
    setExpanded((prev) => new Set([...prev].filter((p) => p !== dirPath && !p.startsWith(`${dirPath}/`))));
    setChildrenMap((prev) =>
      Object.fromEntries(Object.entries(prev).filter(([k]) => k !== dirPath && !k.startsWith(`${dirPath}/`))),
    );
  };

  // 删除走统一确认对话框：菜单项仅打开 Modal，用户确认后才真正执行删除。
  const startDelete = (item: Entry) => {
    setMenu(null);
    setDeleting(item);
  };

  const confirmDelete = async () => {
    const item = deleting;
    if (!item) return;
    setDeletingBusy(true);
    try {
      await filesApi.del(item.path, rootPath);
      if (item.entry.type === "directory") pruneSubtree(item.path);
      const idx = item.path.lastIndexOf("/");
      void loadChildren(idx === -1 ? "" : item.path.slice(0, idx));
      setDeleting(null);
    } catch (e) {
      setError(String(e));
      setDeleting(null);
    } finally {
      setDeletingBusy(false);
    }
  };

  const searchActive = searchQuery.trim().length > 0;

  /** 搜索匹配：文件按名称；目录自身命中或其已加载子级中存在命中。 */
  const matchesQuery = (item: Entry): boolean => {
    if (!searchActive) return true;
    const q = searchQuery.trim().toLowerCase();
    if (item.entry.name.toLowerCase().includes(q)) return true;
    if (item.entry.type === "directory") return (childrenMap[item.path] ?? []).some(matchesQuery);
    return false;
  };

  /** 目录下是否存在命中的已加载子级（搜索时用于自动展开命中分支）。 */
  const hasMatchDesc = (dirPath: string) => (childrenMap[dirPath] ?? []).some(matchesQuery);

  const renderCreateInput = (depth: number) => (
    <div className="flex h-7 items-center gap-1.5 rounded pr-2" style={indentOf(depth)}>
      {creating?.kind === "folder" ? (
        <Folder size={14} className="shrink-0 text-[var(--color-accent)]" />
      ) : (
        <FileTypeIcon name={createName || "file"} />
      )}
      <input
        autoFocus
        type="text"
        value={createName}
        onChange={(e) => setCreateName(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void confirmCreate();
          if (e.key === "Escape") setCreating(null);
        }}
        onBlur={() => setCreating(null)}
        placeholder={creating?.kind === "folder" ? "文件夹名称" : "文件名"}
        className="min-w-0 flex-1 bg-transparent text-12 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-quaternary)]"
      />
    </div>
  );

  const renderRenameInput = (item: Entry, depth: number) => (
    <div className="flex h-7 items-center gap-1.5 rounded pr-2" style={indentOf(depth)}>
      {item.entry.type === "directory" ? (
        <Folder size={14} className="shrink-0 text-[var(--color-accent)]" />
      ) : (
        <FileTypeIcon name={item.entry.name} />
      )}
      <input
        autoFocus
        type="text"
        value={renameValue}
        onChange={(e) => setRenameValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void confirmRename();
          if (e.key === "Escape") setRenaming(null);
        }}
        onBlur={() => setRenaming(null)}
        className="min-w-0 flex-1 bg-transparent text-12 text-[var(--color-text-primary)] outline-none"
      />
    </div>
  );

  /** 渲染某目录的子级行（含内联新建输入）。depth 为子级的树深度。 */
  const renderChildren = (dirPath: string, depth: number): ReactNode => {
    const children = childrenMap[dirPath] ?? [];
    const visible = searchActive ? children.filter(matchesQuery) : children;
    return (
      <>
        {creating?.parentPath === dirPath && renderCreateInput(depth)}
        {visible.map((item) => renderEntry(item, depth))}
      </>
    );
  };

  const renderEntry = (item: Entry, depth: number): ReactNode => {
    if (renaming?.path === item.path) return renderRenameInput(item, depth);
    const isDir = item.entry.type === "directory";
    // 搜索时命中分支自动展开显示；平时按展开集合。
    const isOpen = isDir && (expanded.has(item.path) || (searchActive && hasMatchDesc(item.path)));
    const childrenLoaded = isDir ? childrenMap[item.path] !== undefined : false;
    return (
      <Fragment key={item.path}>
        <Tooltip content={item.path} variant="multiline" side="right" wrapperClassName="block w-full">
          <button
            onClick={() => handleEntryClick(item)}
            onDoubleClick={() => handleEntryDoubleClick(item)}
            onContextMenu={(e) => openMenu(e, item)}
            className="flex w-full items-center gap-1.5 rounded py-1 pr-1.5 text-left text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            style={indentOf(depth)}
          >
            {isDir ? (
              isOpen ? (
                <ChevronDown size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              ) : (
                <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              )
            ) : (
              <span className="w-3.5 shrink-0" />
            )}
            {isDir ? (
              isOpen ? (
                <FolderOpen size={14} className="shrink-0 text-[var(--color-accent)]" />
              ) : (
                <Folder size={14} className="shrink-0 text-[var(--color-accent)]" />
              )
            ) : (
              <FileTypeIcon name={item.entry.name} />
            )}
            <span className="truncate">{item.entry.name}</span>
          </button>
        </Tooltip>
        {isOpen &&
          (childrenLoaded ? (
            renderChildren(item.path, depth + 1)
          ) : loadingDirs.has(item.path) ? (
            <div
              className="py-1 text-11 text-[var(--color-text-tertiary)]"
              style={{ paddingLeft: 6 + (depth + 1) * 12 + 18 }}
            >
              加载中...
            </div>
          ) : null)}
      </Fragment>
    );
  };

  const rootChildren = childrenMap[""] ?? [];
  const noVisible = searchActive ? !rootChildren.some(matchesQuery) : rootChildren.length === 0;

  return (
    <div className="flex h-full flex-col text-12">
      {/* 文件树 header：工作区名 + 新建菜单 + 搜索框 */}
      <div
        className="flex flex-col gap-1.5 px-3 py-2 bg-[var(--color-bg-panel)] border-b border-[var(--color-border-default)] shrink-0"
        onContextMenu={(e) => openMenu(e, null)}
      >
        <div className="flex items-center justify-between">
          <Tooltip content={rootPath || "工作区"} variant="multiline" side="right" wrapperClassName="flex min-w-0">
            <span className="flex min-w-0 items-center gap-1.5 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
              <FolderOpen size={13} className="text-[var(--color-accent)] shrink-0" />
              <span className="truncate">{dirLabel}</span>
            </span>
          </Tooltip>
          <div className="flex items-center shrink-0">
            <Tooltip content="更多操作" side="bottom">
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  openMenu(e, null);
                }}
                aria-label="更多操作"
                className="p-1 rounded-sm text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <Plus size={12} />
              </button>
            </Tooltip>
          </div>
        </div>
        <div className="flex h-7 items-center gap-1.5 field-xs px-2">
          <Search size={13} className="shrink-0 text-[var(--color-text-tertiary)]" />
          <input
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="搜索文件"
            className="min-w-0 flex-1 bg-transparent text-11 text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)]"
          />
          {searchQuery && (
            <Tooltip content="清空搜索" side="bottom">
              <button
                onClick={() => setSearchQuery("")}
                aria-label="清空搜索"
                className="grid h-4 w-4 place-items-center rounded text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <X size={11} />
              </button>
            </Tooltip>
          )}
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-1.5">
        {error && (
          <div className="px-2 py-1 mb-1 text-11 text-[var(--color-error)]">加载失败: {error}</div>
        )}
        {renderChildren("", 0)}
        {noVisible && !creating && !loadingDirs.has("") && !error && (
          <div className="px-3 py-1 text-11 text-[var(--color-text-quaternary)]">
            {searchActive ? "无匹配结果" : "（空目录）"}
          </div>
        )}
      </div>

      {/* 文件树右键菜单：显隐走 PopoverPanel（dir="down"），与其它下拉同款 spring 进场。 */}
      <PopoverPanel
        open={Boolean(menu)}
        dir="down"
        className="fixed z-[var(--z-context-menu)] w-44 rounded-md bg-[var(--color-bg-panel)] py-1 shadow-[var(--shadow-xl)] theme-transition"
        style={
          menu
            ? {
                left: Math.min(menu.x, window.innerWidth - 180),
                top: Math.min(menu.y, window.innerHeight - 220),
              }
            : undefined
        }
      >
        {menu && (
        <div onClick={(e) => e.stopPropagation()}>
          <button className={MENU_ITEM} onClick={() => startCreate(createParentFor(menu.target), "file")}>
            <FilePlus size={14} className="text-[var(--color-text-tertiary)]" />
            新建文件
          </button>
          <button className={MENU_ITEM} onClick={() => startCreate(createParentFor(menu.target), "folder")}>
            <FolderPlus size={14} className="text-[var(--color-text-tertiary)]" />
            新建文件夹
          </button>
          {menu.target && (
            <>
              <div className="my-1 border-t border-[var(--color-border-default)]" />
              <button className={MENU_ITEM} onClick={() => startRename(menu.target!)}>
                <Pencil size={14} className="text-[var(--color-text-tertiary)]" />
                重命名
              </button>
              <button
                className={`${MENU_ITEM} text-[var(--color-error)] hover:bg-[var(--color-error-subtle)]`}
                onClick={() => startDelete(menu.target!)}
              >
                <Trash2 size={14} />
                删除
              </button>
            </>
          )}
          <div className="my-1 border-t border-[var(--color-border-default)]" />
          <button className={MENU_ITEM} onClick={refresh}>
            <RefreshCw size={14} className="text-[var(--color-text-tertiary)]" />
            刷新
          </button>
        </div>
        )}
      </PopoverPanel>

      {/* 删除确认：app 统一对话框（warning 红色确认键），确认后才执行删除 */}
      <Modal
        isOpen={deleting !== null}
        onClose={() => setDeleting(null)}
        title="删除确认"
        type="warning"
        message={`确定删除「${deleting?.entry.name ?? ""}」吗？此操作不可撤销。`}
        confirmText="删除"
        isLoading={deletingBusy}
        onConfirm={() => void confirmDelete()}
      />
    </div>
  );
}
