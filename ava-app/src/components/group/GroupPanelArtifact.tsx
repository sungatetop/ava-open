// 群面板 Canvas 标签页：群成员 / 群文件（原右侧折叠面板纳入 Canvas，对齐团队面板用法）。
// 由群聊视图在进入时创建、离开时关闭（仅群聊可用）；数据直接取自 groupStore，
// 避免与群聊视图做 props 透传。
import { useMemo, useRef, useState } from "react";
import {
  Check,
  Download,
  FileText,
  File,
  FileArchive,
  FileSpreadsheet,
  FileImage,
  Loader2,
  Paperclip,
  Users,
  Crown,
  UserPlus,
} from "lucide-react";
import { useGroupStore } from "../../store/groupStore";
import { useCanvasStore } from "../../store/canvasStore";
import { useToastStore } from "../../store/toastStore";
import { groupsApi } from "../../api/groups";
import { filesApi } from "../../api/files";
import { isTextReadable, artifactTypeOf, langOf } from "../../utils/artifactExtractor";
import { artifactFileId } from "../../utils/artifactKey";
import type { GroupFile } from "../../types/group";
import { Tooltip } from "../common/Tooltip";
import { InviteMembersModal } from "./InviteMembersModal";

/** 群面板 Canvas 标签 id（全局唯一，随群聊视图开合）。 */
export const GROUP_PANEL_ARTIFACT_ID = "group-panel";

/** 创建/激活群面板标签（固定 id，重复调用只切到前台，不新增 tab；setArtifact 同时打开 Canvas）。 */
export function openGroupPanelTab(): void {
  useCanvasStore.getState().setArtifact({
    id: GROUP_PANEL_ARTIFACT_ID,
    title: "群面板",
    type: "group_panel",
    content: "",
  });
}

/** group.id → 镜像工作区路径的就绪 Promise（模块级缓存：面板与群聊视图共享，避免重复同步）。 */
const groupWsCache = new Map<string, Promise<string>>();

/** 确保群资源镜像工作区就绪并返回其路径（首次调用触发后端同步；失败抛出且不缓存）。 */
export function ensureGroupWorkspace(groupId: string): Promise<string> {
  let pending = groupWsCache.get(groupId);
  if (!pending) {
    pending = groupsApi.workspace(groupId).then((res) => res.path);
    groupWsCache.set(groupId, pending);
    pending.catch(() => groupWsCache.delete(groupId));
  }
  return pending;
}

/** 字节数人性化显示。 */
function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
}

/** 按扩展名选择文件图标。 */
function fileIcon(name: string) {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"].includes(ext))
    return <FileImage size={16} className="shrink-0 text-[var(--color-info)]" />;
  if (["zip", "rar", "7z", "tar", "gz"].includes(ext))
    return <FileArchive size={16} className="shrink-0 text-[var(--color-warning)]" />;
  if (["xls", "xlsx", "csv"].includes(ext))
    return <FileSpreadsheet size={16} className="shrink-0 text-[var(--color-success)]" />;
  if (["txt", "md", "pdf", "doc", "docx"].includes(ext))
    return <FileText size={16} className="shrink-0 text-[var(--color-accent)]" />;
  return <File size={16} className="shrink-0 text-[var(--color-text-tertiary)]" />;
}

export function GroupPanelArtifact() {
  const groups = useGroupStore((s) => s.groups);
  const currentGroupId = useGroupStore((s) => s.currentGroupId);
  const files = useGroupStore((s) => s.files);
  const filesLoading = useGroupStore((s) => s.filesLoading);
  const downloadFile = useGroupStore((s) => s.downloadFile);
  const uploadFile = useGroupStore((s) => s.uploadFile);
  // 群资源镜像路径仅用于打开文件（ensureGroupWorkspace 已模块级缓存）。
  const [, setWsReady] = useState(0);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const wsPathRef = useRef<string | null>(null);
  // 邀请成员弹窗开关（仅群主可发起，入口随 my_role 显隐）。
  const [isInviteOpen, setIsInviteOpen] = useState(false);

  const group = useMemo(
    () => groups.find((g) => g.id === currentGroupId) ?? null,
    [groups, currentGroupId],
  );

  // 文件按修改时间倒序（新上传的在前）。
  const sortedFiles = useMemo(
    () => [...files].filter((f) => !f.is_dir).sort((a, b) => b.modified_at - a.modified_at),
    [files],
  );

  const handlePickFile = () => {
    if (!currentGroupId) return;
    fileInputRef.current?.click();
  };

  const handleFileChosen = (e: React.ChangeEvent<HTMLInputElement>) => {
    const picked = e.target.files?.[0];
    e.target.value = "";
    if (picked && currentGroupId) {
      void uploadFile(currentGroupId, picked);
    }
  };

  /** 点击文件项：确保群资源镜像就绪后，在群资源 Canvas 中打开该文件
   *  （下载保留为文件项悬停独立按钮）。 */
  const openGroupFile = async (file: GroupFile) => {
    if (!group) return;
    let wsPath = wsPathRef.current;
    if (!wsPath) {
      try {
        wsPath = await ensureGroupWorkspace(group.id);
        wsPathRef.current = wsPath;
        setWsReady((v) => v + 1);
      } catch (err) {
        useToastStore.getState().addToast("error", "群资源工作区加载失败", String(err));
        return;
      }
    }
    // square 路径（groups/<gid>/…）→ 镜像内相对路径。
    const prefix = `groups/${group.id}/`;
    const rel = file.path.startsWith(prefix) ? file.path.slice(prefix.length) : file.name;
    const store = useCanvasStore.getState();
    // 已打开同路径文件：直接切换，不重复创建（键含工作区根，避免与其它工作区同名文件串味）。
    const artifactId = artifactFileId(wsPath, rel);
    const existing = store.artifacts.find((a) => a.id === artifactId);
    if (existing) {
      store.switchArtifact(existing.id);
      return;
    }
    const type = artifactTypeOf(file.name);
    // 文本类预读内容；二进制保留路径由渲染层经 base64 加载。
    const textLike = isTextReadable(type, file.name);
    let content = rel;
    if (textLike) {
      try {
        content = (await filesApi.read(rel, wsPath)).content;
      } catch {
        content = rel;
      }
    }
    store.setArtifact({
      id: artifactId,
      title: file.name,
      type,
      content,
      language: type === "code" ? langOf(file.name) : undefined,
      filePath: rel,
    });
  };

  if (!group) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--color-text-tertiary)]">
        群聊不存在
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden bg-[var(--color-bg-panel)] theme-transition">
      {/* 群成员 */}
      <section className="flex min-h-0 flex-1 flex-col">
        <div className="flex shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-3 py-2">
          <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-[var(--color-text-secondary)]">
            <Users size={13} />
            群成员
          </span>
          <div className="flex items-center gap-1">
            {group.my_role === "owner" && group.my_status === "Joined" && (
              <Tooltip content="邀请成员" side="top">
                <button
                  onClick={() => setIsInviteOpen(true)}
                  aria-label="邀请成员"
                  className="rounded-sm p-0.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
                >
                  <UserPlus size={13} />
                </button>
              </Tooltip>
            )}
            <span className="inline-flex min-w-[18px] items-center justify-center rounded-full bg-[var(--color-bg-active)] px-1.5 py-0.5 text-11 font-medium leading-none text-[var(--color-text-secondary)]">
              {group.members.length}
            </span>
          </div>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto custom-scrollbar px-1.5 py-1.5">
          {group.members.map((m) => (
            <Tooltip key={m.peer_id} content={m.peer_id} variant="multiline" wrapperClassName="block">
              <div className="flex items-center gap-2 rounded-sm px-2 py-1.5">
                <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-[var(--color-accent-subtle)] text-11 font-semibold text-[var(--color-accent)]">
                  {(m.name || m.peer_id).slice(0, 1).toUpperCase()}
                </span>
                <span
                  className={`min-w-0 flex-1 truncate text-xs ${
                    m.is_self
                      ? "font-semibold text-[var(--color-text-primary)]"
                      : "text-[var(--color-text-primary)]"
                  }`}
                >
                  {m.name || m.peer_id}
                  {m.is_self && <span className="ml-1 text-11 font-normal text-[var(--color-text-tertiary)]">（我）</span>}
                </span>
                {m.role === "owner" && (
                  <Tooltip content="群主" side="top" wrapperClassName="inline-flex shrink-0">
                    <span>
                      <Crown size={12} className="text-[var(--color-warning)]" />
                    </span>
                  </Tooltip>
                )}
                {m.status === "Invited" && (
                  <span className="shrink-0 text-10 text-[var(--color-text-tertiary)]">待接受</span>
                )}
                {m.status === "Joined" && !m.is_self && (
                  <Check size={12} className="shrink-0 text-[var(--color-text-quaternary)]" />
                )}
              </div>
            </Tooltip>
          ))}
        </div>
      </section>

      {/* 群文件 */}
      <section className="flex min-h-0 flex-[1.2] flex-col border-t border-[var(--color-border-subtle)]">
        <div className="flex shrink-0 items-center justify-between border-b border-[var(--color-border-subtle)] px-3 py-2">
          <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-[var(--color-text-secondary)]">
            <Paperclip size={13} />
            群文件
          </span>
          <div className="flex items-center gap-1">
            <Tooltip content="上传文件到群资源区" side="top">
              <button
                onClick={handlePickFile}
                aria-label="上传文件到群资源区"
                className="rounded-sm p-0.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
              >
                <Paperclip size={13} className="rotate-[-45deg]" />
              </button>
            </Tooltip>
            <span className="inline-flex min-w-[18px] items-center justify-center rounded-full bg-[var(--color-bg-active)] px-1.5 py-0.5 text-11 font-medium leading-none text-[var(--color-text-secondary)]">
              {sortedFiles.length}
            </span>
          </div>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto custom-scrollbar px-1.5 py-1.5">
          {filesLoading ? (
            <div className="flex items-center justify-center gap-1.5 py-6 text-11 text-[var(--color-text-tertiary)]">
              <Loader2 size={13} className="animate-spin" /> 加载中…
            </div>
          ) : sortedFiles.length === 0 ? (
            <div className="flex flex-col items-center gap-1 py-6 text-11 text-[var(--color-text-tertiary)]">
              <File size={16} />
              暂无群文件
            </div>
          ) : (
            sortedFiles.map((f: GroupFile) => (
              <div
                key={f.path}
                className="group flex w-full items-center gap-2 rounded-sm px-2 py-1.5 transition-colors hover:bg-[var(--color-bg-hover)]"
              >
                <Tooltip
                  content={`${f.name} · 点击查看`}
                  variant="multiline"
                  wrapperClassName="flex min-w-0 flex-1"
                >
                  <button
                    onClick={() => void openGroupFile(f)}
                    className="flex min-w-0 flex-1 items-center gap-2 text-left"
                  >
                    {fileIcon(f.name)}
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-xs text-[var(--color-text-primary)]">
                        {f.name}
                      </span>
                      <span className="block text-11 text-[var(--color-text-tertiary)]">
                        {formatSize(f.size)}
                        {f.owner_name ? ` · ${f.owner_name}` : ""}
                      </span>
                    </span>
                  </button>
                </Tooltip>
                <Tooltip content="下载" side="top" wrapperClassName="inline-flex shrink-0">
                  <button
                    onClick={() => currentGroupId && void downloadFile(currentGroupId, f.path, f.name)}
                    aria-label="下载"
                    className="text-[var(--color-text-quaternary)] opacity-0 transition-opacity hover:text-[var(--color-text-secondary)] group-hover:opacity-100"
                  >
                    <Download size={13} />
                  </button>
                </Tooltip>
              </div>
            ))
          )}
        </div>
      </section>

      <input
        ref={fileInputRef}
        type="file"
        className="hidden"
        onChange={handleFileChosen}
      />

      {/* 邀请成员弹窗（群主追加新实例，复用建群一次性邀请链路）。 */}
      <InviteMembersModal
        isOpen={isInviteOpen}
        onClose={() => setIsInviteOpen(false)}
        group={group}
      />
    </div>
  );
}
