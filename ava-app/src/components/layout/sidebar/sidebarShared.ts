import type { Session } from "../../../store/chatStore";

/** 侧边栏每个工作空间分组每次渲染/加载的会话条数。 */
export const PAGE_SIZE = 20;

/** 工作空间操作菜单项基础样式（文字颜色由各菜单项自行指定）。 */
export const WS_MENU_ITEM =
  "flex w-full items-center gap-2 px-3 py-1.5 text-left text-12 transition-colors hover:bg-[var(--color-bg-hover)]";

/** 工作空间行内 hover 操作按钮样式。 */
export const WS_ROW_ACTION =
  "grid h-5 w-5 place-items-center rounded-sm text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]";

/** 按定时任务折叠的会话组：同一任务（标题=任务描述）的多次运行会话。 */
export interface TaskGroup {
  key: string;
  title: string;
  sessions: Session[];
}

/** 工作空间内的渲染条目：普通会话平铺，任务会话按定时任务折叠成组。 */
export type WorkspaceEntry =
  | { kind: "session"; session: Session }
  | { kind: "taskGroup"; group: TaskGroup };

/** 工作空间分组渲染项。 */
export interface WorkspaceGroup {
  id: string;
  path: string;
  sessions: Session[];
}

/** 群工作区会话判定：群聊唤起/群任务产生的会话 cwd 为 <AVA_HOME>/group-workspaces/<gid>/，
 *  归属群聊域（TEAM 群视图），不在主界面「工作空间」侧栏展示。 */
export function isGroupWorkspaceSession(session: Session): boolean {
  return session.workspace_path.includes("group-workspaces");
}

export function formatRelativeTime(iso: string): string {
  if (!iso) return "";
  // 后端 updated_at 为毫秒时间戳字符串（now_str/file_mtime_str），需转数字解析。
  const time = /^\d+$/.test(iso) ? Number(iso) : new Date(iso).getTime();
  if (Number.isNaN(time)) return "";
  const diff = Date.now() - time;
  const minute = 60_000;
  const hour = 60 * minute;
  const day = 24 * hour;
  if (diff < minute) return "刚刚";
  if (diff < hour) return `${Math.floor(diff / minute)} 分钟前`;
  if (diff < day) return `${Math.floor(diff / hour)} 小时前`;
  if (diff < 7 * day) return `${Math.floor(diff / day)} 天前`;
  return new Date(time).toLocaleDateString();
}

/** 会话行右侧信息簇时间：今日 HH:mm / 昨天 HH:mm / 7 日内 周X / 更早 M月D日（评审 §6.3.2）。 */
export function formatShortTime(iso: string): string {
  if (!iso) return "";
  const time = /^\d+$/.test(iso) ? Number(iso) : new Date(iso).getTime();
  if (Number.isNaN(time)) return "";
  const date = new Date(time);
  const hhmm = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  const now = new Date();
  const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const day = 86_400_000;
  if (time >= todayStart) return hhmm;
  if (time >= todayStart - day) return `昨天 ${hhmm}`;
  if (time >= todayStart - 6 * day) return `周${"日一二三四五六"[date.getDay()]}`;
  return `${date.getMonth() + 1}月${date.getDate()}日`;
}
