// Git 审查（Review）视图：在 Canvas 的「审查」标签中展示工作区 git 状态、差异与提交。
// 对齐 Qbot 的 GitView。
import { useEffect, useState, useCallback, useMemo } from "react";
import { GitBranch, FileDiff, History, RefreshCw, Rocket } from "lucide-react";
import { gitApi, GitChange, GitCommit } from "../../api/git";
import { useChatStore } from "../../store/chatStore";
import { Tooltip } from "../common/Tooltip";
import { WorktreePublishPanel } from "./WorktreePublishPanel";

interface GitViewProps {
  workspacePath?: string;
}

type Tab = "status" | "diff" | "log" | "publish";

const STATUS_LABEL: Record<string, string> = {
  " ": "未修改",
  M: "已修改",
  A: "新增",
  D: "已删除",
  R: "已重命名",
  C: "已复制",
  U: "未合并",
  "?": "未跟踪",
};

function statusText(c: GitChange): string {
  const i = STATUS_LABEL[c.index] ?? c.index;
  const w = STATUS_LABEL[c.worktree] ?? c.worktree;
  if (c.status === "??") return "未跟踪";
  if (c.index !== " " && c.worktree !== " ") return `已暂存(${i}) + 工作区(${w})`;
  if (c.index !== " ") return `已暂存(${i})`;
  return `工作区(${w})`;
}

/** diff 行类型：add/del/context/meta（diff --git 头与 @@ hunk 行）。 */
type DiffLineType = "add" | "del" | "ctx" | "meta";

interface DiffLine {
  type: DiffLineType;
  text: string;
}

/** 按文件分节的 diff（由 unified diff 文本解析）。 */
interface DiffSection {
  /** 文件路径（取 b/ 侧新路径；删除文件保留 a/ 侧） */
  path: string;
  /** 所属 diff 块（暂存区/工作区），用于滚动定位 id。 */
  source: "staged" | "unstaged";
  lines: DiffLine[];
  additions: number;
  deletions: number;
}

/** 解析 unified diff 文本为按文件分节的行序列；空文本返回空数组。 */
function parseDiffSections(text: string, source: "staged" | "unstaged"): DiffSection[] {
  if (!text.trim()) return [];
  const sections: DiffSection[] = [];
  let current: DiffSection | null = null;
  for (const line of text.split("\n")) {
    if (line.startsWith("diff --git ")) {
      current = { path: "", source, lines: [], additions: 0, deletions: 0 };
      sections.push(current);
      current.lines.push({ type: "meta", text: line });
      continue;
    }
    if (!current) continue; // diff 块之前的杂散输出（如 warning 行）忽略
    if (line.startsWith("+++ b/")) {
      current.path = line.slice(6).trim();
    } else if (line.startsWith("--- a/")) {
      if (!current.path) current.path = line.slice(5).trim();
    } else if (line.startsWith("--- /dev/null") || line.startsWith("+++ /dev/null")) {
      // 新增/删除文件的空侧，不产生行
    } else if (line.startsWith("@@")) {
      current.lines.push({ type: "meta", text: line });
    } else if (line.startsWith("+")) {
      current.additions += 1;
      current.lines.push({ type: "add", text: line });
    } else if (line.startsWith("-")) {
      current.deletions += 1;
      current.lines.push({ type: "del", text: line });
    } else {
      current.lines.push({ type: "ctx", text: line });
    }
  }
  // 未取到路径的残缺节（输出截断等异常）丢弃。
  return sections.filter((s) => s.path);
}

/** diff 行配色：+/- 行着语义色背景，meta 弱化，context 常规。 */
function diffLineClass(type: DiffLineType): string {
  switch (type) {
    case "add":
      return "bg-[var(--color-success-subtle)] text-[var(--color-success)]";
    case "del":
      return "bg-[var(--color-error-subtle)] text-[var(--color-error)]";
    case "meta":
      return "text-[var(--color-text-tertiary)]";
    default:
      return "text-[var(--color-text-secondary)]";
  }
}

export function GitView({ workspacePath }: GitViewProps) {
  const [tab, setTab] = useState<Tab>("status");
  const [branch, setBranch] = useState("");
  const [isRepo, setIsRepo] = useState(false);
  const [changes, setChanges] = useState<GitChange[]>([]);
  const [stagedDiff, setStagedDiff] = useState("");
  const [unstagedDiff, setUnstagedDiff] = useState("");
  const [commits, setCommits] = useState<GitCommit[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const s = await gitApi.status(workspacePath ?? "");
      setBranch(s.branch);
      setIsRepo(s.isRepo);
      setChanges(s.changes);
      const d = await gitApi.diff(workspacePath ?? "");
      setStagedDiff(d.staged);
      setUnstagedDiff(d.unstaged);
      const l = await gitApi.log(workspacePath ?? "", 20);
      setCommits(l.commits);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, [workspacePath]);

  // 订阅 Agent 文件变更：chatStore.fileRevision 自增时自动刷新（保留手动按钮），
  // 覆盖 tool_end / run_end / workspace_changes 等全部刷新信号。
  const fileRevision = useChatStore((s) => s.fileRevision);
  useEffect(() => {
    void refresh();
  }, [refresh, fileRevision]);

  const stagedSections = useMemo(() => parseDiffSections(stagedDiff, "staged"), [stagedDiff]);
  const unstagedSections = useMemo(() => parseDiffSections(unstagedDiff, "unstaged"), [unstagedDiff]);

  /** path -> {add, del}：暂存+工作区累加（同文件两处变更加总）。 */
  const diffStats = useMemo(() => {
    const map = new Map<string, { add: number; del: number }>();
    for (const s of [...stagedSections, ...unstagedSections]) {
      const cur = map.get(s.path) ?? { add: 0, del: 0 };
      map.set(s.path, { add: cur.add + s.additions, del: cur.del + s.deletions });
    }
    return map;
  }, [stagedSections, unstagedSections]);

  /** 点击变更条目：切到差异 tab 并滚动定位到该文件分节。 */
  const openDiffFor = useCallback(
    (path: string) => {
      const target = [...stagedSections, ...unstagedSections].find((s) => s.path === path);
      if (!target) return;
      setTab("diff");
      // 等 diff tab 渲染完成后再滚动定位。
      window.setTimeout(() => {
        document
          .getElementById(`diffsec-${target.source}-${encodeURIComponent(path)}`)
          ?.scrollIntoView({ behavior: "smooth", block: "start" });
      }, 60);
    },
    [stagedSections, unstagedSections],
  );

  const tabs: { id: Tab; label: string; icon: React.ReactNode }[] = [
    { id: "status", label: "变更", icon: <GitBranch size={13} /> },
    { id: "diff", label: "差异", icon: <FileDiff size={13} /> },
    { id: "log", label: "提交", icon: <History size={13} /> },
    { id: "publish", label: "发布", icon: <Rocket size={13} /> },
  ];

  return (
    <div className="flex h-full min-h-0 flex-col bg-[var(--color-bg-app)] theme-transition">
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3">
        <div className="flex items-center gap-1">
          {tabs.map((t) => (
            <button
              key={t.id}
              type="button"
              onClick={() => setTab(t.id)}
              className={`flex items-center gap-1.5 rounded-md px-2.5 py-1 text-12 font-medium transition-colors ${
                tab === t.id
                  ? "bg-[var(--color-bg-hover)] text-[var(--color-text-primary)]"
                  : "text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
              }`}
            >
              {t.icon}
              {t.label}
            </button>
          ))}
        </div>
        <div className="flex items-center gap-2">
          {isRepo && (
            <span className="flex items-center gap-1 text-11 text-[var(--color-text-tertiary)]">
              <GitBranch size={12} />
              {branch || "master"}
            </span>
          )}
          <Tooltip content="刷新" side="bottom">
            <button
              type="button"
              onClick={() => void refresh()}
              aria-label="刷新"
              className="grid h-6 w-6 place-items-center rounded text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-accent)]"
            >
              <RefreshCw size={13} className={loading ? "animate-spin" : ""} />
            </button>
          </Tooltip>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-4">
        {error && (
          <div className="py-10 text-center">
            <p className="text-12 text-[var(--color-error)]">加载失败：{error}</p>
            <button
              type="button"
              onClick={() => void refresh()}
              className="mt-2 rounded-md border border-[var(--color-border-default)] px-3 py-1 text-12 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
            >
              重试
            </button>
          </div>
        )}
        {!error && !isRepo && (
          <p className="py-10 text-center text-12 text-[var(--color-text-tertiary)]">
            当前工作区不是 Git 仓库
          </p>
        )}

        {tab === "status" && isRepo && !error && (
          <div className="space-y-1">
            {changes.length === 0 && (
              <p className="py-10 text-center text-12 text-[var(--color-text-tertiary)]">工作区干净</p>
            )}
            {changes.map((c, i) => {
              const stats = diffStats.get(c.path);
              const openable = Boolean(stats);
              return (
                <button
                  key={`${c.path}-${i}`}
                  type="button"
                  onClick={() => openDiffFor(c.path)}
                  disabled={!openable}
                  // eslint-disable-next-line ava-style/no-native-title -- 文件行悬浮提示，键盘可达性另行改造
                  title={openable ? "查看该文件的差异" : undefined}
                  className={`flex w-full items-center gap-3 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-2 text-left text-12 ${
                    openable ? "cursor-pointer transition-colors hover:bg-[var(--color-bg-hover)]" : "cursor-default"
                  }`}
                >
                  <span className="w-3 shrink-0 text-[var(--color-accent)]">{c.status}</span>
                  <span className="min-w-0 flex-1 truncate font-mono text-[var(--color-text-primary)]">{c.path}</span>
                  {stats && (
                    <span className="shrink-0 font-mono text-11">
                      <span className="text-[var(--color-success)]">+{stats.add}</span>{" "}
                      <span className="text-[var(--color-error)]">−{stats.del}</span>
                    </span>
                  )}
                  <span className="shrink-0 text-11 text-[var(--color-text-tertiary)]">{statusText(c)}</span>
                </button>
              );
            })}
          </div>
        )}

        {tab === "diff" && isRepo && !error && (
          <div className="space-y-5">
            <DiffGroup title="暂存区" sections={stagedSections} />
            <DiffGroup title="工作区" sections={unstagedSections} />
          </div>
        )}

        {tab === "log" && isRepo && !error && (
          <div className="space-y-1">
            {commits.length === 0 && (
              <div className="empty-state compact">
                <div className="es-ico">
                  <GitBranch size={18} />
                </div>
                <div className="es-title">暂无提交</div>
              </div>
            )}
            {commits.map((c) => (
              <div
                key={c.hash}
                // eslint-disable-next-line ava-style/no-native-title -- 提交主题悬浮提示，键盘可达性另行改造
                title={c.subject}
                className="flex items-center gap-3 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-2 text-12"
              >
                <span className="w-2 h-2 shrink-0 rounded-full bg-[var(--color-accent)]" />
                <button
                  type="button"
                  // eslint-disable-next-line ava-style/no-native-title -- 操作提示，键盘可达性另行改造
                  title="点击复制完整 hash"
                  onClick={() => void navigator.clipboard.writeText(c.hash).catch(() => {})}
                  className="shrink-0 font-mono text-[var(--color-accent)] hover:underline"
                >
                  {c.hash}
                </button>
                <span className="min-w-0 flex-1 truncate text-[var(--color-text-primary)]">{c.subject}</span>
                <span className="shrink-0 text-11 text-[var(--color-text-tertiary)]">
                  {c.author} · {c.date}
                </span>
              </div>
            ))}
          </div>
        )}

        {tab === "publish" && !error && <WorktreePublishPanel workspacePath={workspacePath ?? ""} />}
      </div>
    </div>
  );
}

/** 一组 diff（暂存区/工作区）：标题 + 按文件分节。 */
function DiffGroup({ title, sections }: { title: string; sections: DiffSection[] }) {
  return (
    <div>
      <h4 className="mb-1 text-11 font-semibold text-[var(--color-text-tertiary)]">{title}</h4>
      {sections.length === 0 ? (
        <p className="text-11 text-[var(--color-text-quaternary)]">无差异</p>
      ) : (
        <div className="space-y-3">
          {sections.map((s) => (
            <DiffSectionView key={`${s.source}-${s.path}`} section={s} />
          ))}
        </div>
      )}
    </div>
  );
}

/** 单文件 diff 分节：sticky 文件头（路径 + 增删统计）+ 行级着色内容。 */
function DiffSectionView({ section }: { section: DiffSection }) {
  return (
    <div
      id={`diffsec-${section.source}-${encodeURIComponent(section.path)}`}
      className="scroll-mt-2 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)]"
    >
      <div className="sticky top-0 z-10 flex items-center gap-2 rounded-t-lg border-b border-[var(--color-border-default)] bg-[var(--color-bg-panel)] px-3 py-1.5">
        <span className="min-w-0 flex-1 truncate font-mono text-11 font-medium text-[var(--color-text-primary)]">
          {section.path}
        </span>
        <span className="shrink-0 font-mono text-11">
          <span className="text-[var(--color-success)]">+{section.additions}</span>{" "}
          <span className="text-[var(--color-error)]">−{section.deletions}</span>
        </span>
      </div>
      <div className="overflow-x-auto py-1">
        {section.lines.map((l, i) => (
          <div key={i} className={`px-3 font-mono text-11 leading-5 whitespace-pre ${diffLineClass(l.type)}`}>
            {l.text || " "}
          </div>
        ))}
      </div>
    </div>
  );
}
