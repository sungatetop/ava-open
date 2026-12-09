// 会话文件变更（workspace changes）类型，镜像 Rust 侧契约
// （ava-server session_run/changes/{store,snapshot}.rs，snake_case 字段）。
// 链路：workspace_changes 事件只发坐标（turn_uuid + seq），摘要与逐文件 diff
// 经 HTTP 按需拉取；live-only，server 重启 / 容量淘汰后 404 → 前端过期占位。

/** 文件变更状态（镜像 Rust `ChangeStatus`，serde snake_case；旧 wire 缺省时按 modified 兜底）。 */
export type ChangeStatus = "added" | "modified" | "deleted" | "renamed";

/** 一个改动文件的列表项（GET .../changes/{seq} 响应 files[] 元素）。 */
export interface WorkspaceChangedFile {
  /** 相对会话工作目录的 posix 路径；工作区外为绝对路径。 */
  path: string;
  /** 展示路径：工作区内相对路径、home 下 `~` 缩写，否则绝对路径。 */
  display: string;
  added: number;
  deleted: number;
  /** 变更状态（P3.1：git `-M` rename 检测）；旧后端 wire 缺省。 */
  status?: ChangeStatus;
  /** 仅 status === "renamed" 时存在：改名前原路径。 */
  old_path?: string;
  /** 二进制（git numstat 报告 `-` 或内容含 NUL），不出 diff 内容；false 时字段缺省。 */
  binary?: boolean;
  /** 任一侧超过单文件字节上限，不出 diff 内容；false 时字段缺省。 */
  oversized?: boolean;
}

/** 一轮 run 的改动摘要（GET /v1/sessions/{id}/changes/{seq} 响应）。 */
export interface WorkspaceChangesSummary {
  seq: number;
  /** 本轮主输入 user item 的血缘 uuid（与 turn_start 同源，卡片按轮归位）。 */
  turn_uuid: string;
  /** display 序排序的改动文件列表（可能截断，total 为全量数）。 */
  files: WorkspaceChangedFile[];
  /** 完整改动文件数（含被截断项）。 */
  total: number;
  added: number;
  deleted: number;
}

/** 一个 unified diff 分段（上下文 3 行）。 */
export interface DiffHunk {
  old_start: number;
  new_start: number;
  /** 分段体（含上下文行），每行 `+`/`-`/空格前缀。 */
  lines: string[];
}

/** 逐文件 diff（GET .../changes/{seq}/files/{index}/diff 响应，三态联合）。 */
export type WorkspaceFileDiff =
  | {
      kind: "text";
      /** 该侧文件是否存在（新建 / 删除提示用）。 */
      before: boolean;
      after: boolean;
      hunks: DiffHunk[];
    }
  | { kind: "binary" }
  | { kind: "oversized" };
