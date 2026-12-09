import { useEffect, useMemo, useRef } from "react";
import { ChevronDown, ChevronRight, Terminal, Search, Pause, Play, Copy, Check } from "lucide-react";
import { motion } from "framer-motion";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import type { AgentTeam } from "../../types/agentTeam";
import { useAgentTeamUiStore, type LogLevel } from "../../store/agentTeamStore";
import { useToastStore } from "../../store/toastStore";
import { Tooltip } from "../common/Tooltip";

interface AgentTeamConsoleProps {
  team: AgentTeam;
  currentTurn: number;
  logs: string[];
  activeAgentId: string | null;
  agentNames: Record<string, string>;
}

interface ParsedLog {
  raw: string;
  level: LogLevel;
  text: string;
}

const detectLogLevel = (raw: string): LogLevel => {
  if (raw.startsWith(">>>")) return "system";
  if (raw.startsWith("❌") || /\b(error|failed|failure|exception)\b/i.test(raw)) return "error";
  if (raw.startsWith("⚠️") || /\b(warn|warning)\b/i.test(raw)) return "warn";
  if (raw.startsWith("✅") || raw.startsWith("🛑")) return "info";
  return "info";
};

const stripLogPrefix = (raw: string): string =>
  raw.replace(/^>>>\s*/, "").replace(/^[❌⚠️✅🛑]\s*/, "");

const parseLog = (raw: string): ParsedLog => ({
  raw,
  level: detectLogLevel(raw),
  text: stripLogPrefix(raw),
});

const LEVEL_STYLE: Record<
  LogLevel,
  { label: string; textClass: string; badgeClass: string; dotClass: string }
> = {
  all: { label: "全部", textClass: "", badgeClass: "text-[var(--color-text-secondary)] bg-[var(--color-bg-panel)] border-[var(--color-border-default)]", dotClass: "bg-[var(--color-text-secondary)]" },
  info: { label: "信息", textClass: "text-[var(--color-text-primary)]", badgeClass: "text-[var(--color-info)] bg-[var(--color-info-subtle)] border-[var(--color-info-muted)]", dotClass: "bg-[var(--color-info)]" },
  warn: { label: "警告", textClass: "text-[var(--color-warning)]", badgeClass: "text-[var(--color-warning)] bg-[var(--color-warning-subtle)] border-[var(--color-warning-muted)]", dotClass: "bg-[var(--color-warning)]" },
  error: { label: "错误", textClass: "text-[var(--color-error)]", badgeClass: "text-[var(--color-error)] bg-[var(--color-error-subtle)] border-[var(--color-error-muted)]", dotClass: "bg-[var(--color-error)]" },
  system: { label: "系统", textClass: "text-[var(--color-text-secondary)]", badgeClass: "text-[var(--color-accent)] bg-[var(--color-accent-subtle)] border-[var(--color-accent-muted)]", dotClass: "bg-[var(--color-accent)]" },
};

const LEVEL_FILTERS: LogLevel[] = ["all", "info", "warn", "error", "system"];

export function AgentTeamConsole({
  team,
  currentTurn,
  logs,
  activeAgentId,
  agentNames,
}: AgentTeamConsoleProps) {
  const logContainerRef = useRef<HTMLDivElement>(null);
  const { copied, copyText } = useCopyFeedback();

  const expanded = useAgentTeamUiStore((s) => s.isConsoleExpanded);
  const toggleConsoleExpanded = useAgentTeamUiStore((s) => s.toggleConsoleExpanded);
  const logLevel = useAgentTeamUiStore((s) => s.logLevel);
  const setLogLevel = useAgentTeamUiStore((s) => s.setLogLevel);
  const logSearchQuery = useAgentTeamUiStore((s) => s.logSearchQuery);
  const setLogSearchQuery = useAgentTeamUiStore((s) => s.setLogSearchQuery);
  const isLogAutoScroll = useAgentTeamUiStore((s) => s.isLogAutoScroll);
  const toggleLogAutoScroll = useAgentTeamUiStore((s) => s.toggleLogAutoScroll);

  const addToast = useToastStore((s) => s.addToast);

  const activeAgentName = activeAgentId ? agentNames[activeAgentId] || activeAgentId : "等待中";
  const progress = useMemo(() => {
    if (team.max_turns <= 0) return 0;
    return Math.min(100, Math.max(0, (currentTurn / team.max_turns) * 100));
  }, [currentTurn, team.max_turns]);

  const parsedLogs = useMemo(() => logs.map(parseLog), [logs]);
  const errorCount = useMemo(
    () => parsedLogs.filter((l) => l.level === "error").length,
    [parsedLogs],
  );

  const filteredLogs = useMemo(() => {
    let result = parsedLogs;
    if (logLevel !== "all") result = result.filter((l) => l.level === logLevel);
    if (logSearchQuery.trim()) {
      const query = logSearchQuery.toLowerCase();
      result = result.filter((l) => l.text.toLowerCase().includes(query));
    }
    return result;
  }, [parsedLogs, logLevel, logSearchQuery]);

  useEffect(() => {
    if (!expanded || !logContainerRef.current || !isLogAutoScroll) return;
    const container = logContainerRef.current;
    requestAnimationFrame(() => {
      container.scrollTo({
        top: container.scrollHeight,
        behavior: filteredLogs.length < 5 ? "smooth" : "auto",
      });
    });
  }, [expanded, filteredLogs, isLogAutoScroll]);

  const handleCopyLogs = async () => {
    const text = filteredLogs.map((l) => l.text).join("\n");
    if (!text) return;
    const ok = await copyText(text);
    if (ok) {
      addToast("success", "已复制", `已复制 ${filteredLogs.length} 条日志到剪贴板`);
    } else {
      addToast("error", "复制失败", "剪贴板不可用，请手动选择文本");
    }
  };

  return (
    <div
      className={`${expanded ? "flex-1 min-h-0" : "shrink-0"} mx-4 mb-4 flex flex-col overflow-hidden rounded-xl border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] theme-transition`}
    >
      <button
        type="button"
        onClick={toggleConsoleExpanded}
        aria-expanded={expanded}
        aria-controls="agent-team-console-content"
        className={`flex w-full items-center justify-between gap-4 bg-[var(--color-bg-panel)] px-4 py-3 text-left ${expanded ? "border-b border-[var(--color-border-subtle)]" : ""}`}
      >
        <div className="flex min-w-0 items-center gap-3">
          <Tooltip
            content={team.status === "running" ? "团队运行中" : "团队未运行"}
            side="top"
            wrapperClassName="inline-flex shrink-0"
          >
            <div
              className={`h-2 w-2 rounded-full ${
                team.status === "running"
                  ? "bg-[var(--color-success)] animate-pulse"
                  : "bg-[var(--color-bg-active)]"
              }`}
            />
          </Tooltip>
          <div className="min-w-0">
            <span className="block text-11 font-semibold tracking-wide text-[var(--color-text-primary)]">
              系统运行状态
            </span>
            {!expanded && (
              <span className="mt-0.5 block truncate text-11 font-medium text-[var(--color-text-tertiary)]">
                当前节点: {activeAgentName} · 日志 {logs.length} 条
                {errorCount > 0 && (
                  <span className="ml-2 text-[var(--color-error)] font-semibold">
                    · {errorCount} 错误
                  </span>
                )}
              </span>
            )}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-3">
          <span className={`rounded-full border px-2.5 py-0.5 text-11 font-semibold tracking-wide ${
            errorCount > 0
              ? "border-[var(--color-error-muted)] bg-[var(--color-error-subtle)] text-[var(--color-error)]"
              : "border-[var(--color-accent-muted)] bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
          }`}>
            轮次: {currentTurn} / {team.max_turns}
          </span>
          {expanded ? (
            <ChevronDown size={15} className="text-[var(--color-text-tertiary)]" />
          ) : (
            <ChevronRight size={15} className="text-[var(--color-text-tertiary)]" />
          )}
        </div>
      </button>

      {expanded && (
        <>
          {/* 进度条区 */}
          <div className="border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-panel)] px-4 py-2.5">
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-4">
                <span className="text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">
                  当前激活节点
                </span>
                <span className="truncate text-11 font-semibold tracking-wide text-[var(--color-accent)]">
                  {activeAgentName}
                </span>
              </div>
              <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--color-bg-active)]">
                <motion.div
                  initial={{ width: 0 }}
                  animate={{ width: `${progress}%` }}
                  className="h-full bg-[var(--color-accent)]"
                />
              </div>
            </div>
          </div>

          {/* 工具栏 */}
          <div className="flex items-center gap-2 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-panel)] px-4 py-1.5 flex-wrap">
            <div className="flex items-center gap-1.5 min-w-0 flex-1">
              <Search size={12} className="text-[var(--color-text-tertiary)] shrink-0" />
              <input
                type="text"
                value={logSearchQuery}
                onChange={(e) => setLogSearchQuery(e.target.value)}
                placeholder="搜索日志..."
                aria-label="搜索日志"
                className="bg-transparent text-11 font-medium text-[var(--color-text-primary)] placeholder:text-[var(--color-text-tertiary)] outline-none min-w-0 flex-1"
              />
              {logSearchQuery && (
                <button
                  type="button"
                  onClick={() => setLogSearchQuery("")}
                  aria-label="清除搜索"
                  className="text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)] text-11 px-1"
                >
                  ✕
                </button>
              )}
            </div>
            <div className="flex items-center gap-1 shrink-0">
              {LEVEL_FILTERS.map((level) => {
                const style = LEVEL_STYLE[level];
                const active = logLevel === level;
                return (
                  <button
                    key={level}
                    type="button"
                    onClick={() => setLogLevel(level)}
                    aria-pressed={active}
                    className={`flex items-center gap-1 px-1.5 py-0.5 rounded-sm text-11 font-semibold tracking-wide border transition-colors ${
                      active
                        ? style.badgeClass
                        : "text-[var(--color-text-tertiary)] bg-transparent border-transparent hover:bg-[var(--color-bg-hover)]"
                    }`}
                  >
                    <span className={`w-1 h-1 rounded-full ${style.dotClass}`} />
                    {style.label}
                  </button>
                );
              })}
            </div>
            <div className="flex items-center gap-1 shrink-0">
              <Tooltip
                content={isLogAutoScroll ? "暂停自动滚动" : "恢复自动滚动"}
                side="top"
                wrapperClassName="inline-flex shrink-0"
              >
                <button
                  type="button"
                  onClick={toggleLogAutoScroll}
                  aria-pressed={!isLogAutoScroll}
                  aria-label={isLogAutoScroll ? "暂停自动滚动" : "恢复自动滚动"}
                  className={`p-1 rounded-sm transition-colors ${
                    isLogAutoScroll
                      ? "text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
                      : "text-[var(--color-warning)] bg-[var(--color-warning-subtle)]"
                  }`}
                >
                  {isLogAutoScroll ? <Pause size={12} /> : <Play size={12} />}
                </button>
              </Tooltip>
              <Tooltip content="复制当前筛选日志" side="top" wrapperClassName="inline-flex shrink-0">
                <button
                  type="button"
                  onClick={handleCopyLogs}
                  aria-label="复制当前筛选日志"
                  disabled={filteredLogs.length === 0}
                  className="p-1 rounded-sm text-[var(--color-text-tertiary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] transition-colors disabled:opacity-30 disabled:cursor-not-allowed"
                >
                  {copied ? (
                    <Check size={12} className="text-[var(--color-success)]" />
                  ) : (
                    <Copy size={12} />
                  )}
                </button>
              </Tooltip>
            </div>
          </div>

          {/* 日志列表 */}
          <div
            id="agent-team-console-content"
            ref={logContainerRef}
            className="min-h-0 flex-1 overflow-y-auto p-4 font-mono text-11 leading-relaxed scroll-smooth custom-scrollbar"
          >
            {logs.length === 0 ? (
              <div className="flex h-full min-h-0 flex-col items-center justify-center gap-3 text-[var(--color-text-tertiary)] opacity-40">
                <Terminal size={26} strokeWidth={2} />
                <p className="text-11 font-semibold tracking-wide">等待团队启动</p>
              </div>
            ) : filteredLogs.length === 0 ? (
              <div className="flex h-full min-h-0 flex-col items-center justify-center gap-2 text-[var(--color-text-tertiary)] opacity-50">
                <Search size={18} />
                <p className="text-11 font-semibold tracking-wide">无匹配日志</p>
              </div>
            ) : (
              <div className="min-h-0 space-y-2">
                {filteredLogs.map((log, i) => {
                  const style = LEVEL_STYLE[log.level];
                  return (
                    <div key={`${i}-${log.raw}`} className="flex gap-2.5">
                      <span className="shrink-0 select-none text-[var(--color-text-tertiary)] font-semibold opacity-40">
                        [{String(i + 1).padStart(2, "0")}]
                      </span>
                      <span className={`shrink-0 w-1.5 h-1.5 rounded-full mt-1.5 ${style.dotClass}`} aria-hidden="true" />
                      <p className={`break-all font-medium tracking-tight whitespace-pre-wrap ${style.textClass}`}>
                        {log.text}
                      </p>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}
