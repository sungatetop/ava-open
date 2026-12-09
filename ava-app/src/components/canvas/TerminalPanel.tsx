// 终端（Terminal）面板：PTY + xterm.js 的原生体验终端。
// 后端保留原始 ANSI 序列（PTY 会话），前端由 xterm.js 做终端模拟——
// cls/color/交互式程序/Ctrl+C 等行为与原生命令行窗口一致。
// 初始目录为当前工作区 workspace_path；配色跟随亮/暗主题的 --terminal-* 变量族。
import { useCallback, useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import type { ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { terminalApi } from "../../api/terminal";

interface TerminalPanelProps {
  workspacePath?: string;
}

/** 从主题变量族读取终端配色（跟随亮/暗主题）。 */
function readTerminalTheme(): ITheme {
  const css = getComputedStyle(document.documentElement);
  const pick = (name: string, fallback: string) => css.getPropertyValue(name).trim() || fallback;
  /* eslint-disable ava-style/no-raw-hex -- xterm 终端主题配色（代码工作面，见 design-tokens.css 灰阶分区约定） */
  return {
    background: pick("--terminal-bg", "#0e1116"),
    foreground: pick("--terminal-text", "#d4d4d4"),
    cursor: pick("--terminal-accent", "#d8a500"),
    cursorAccent: pick("--terminal-bg", "#0e1116"),
    selectionBackground: pick("--terminal-bg-hover", "rgba(148, 163, 184, 0.12)"),
  };
  /* eslint-enable ava-style/no-raw-hex */
}

export function TerminalPanel({ workspacePath }: TerminalPanelProps) {
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const sessionRef = useRef<string | null>(null);
  const exitedRef = useRef(false);

  // 创建 PTY 会话并初始化 xterm 实例。
  const startSession = useCallback(async () => {
    setLoading(true);
    setError(null);
    exitedRef.current = false;
    try {
      const res = await terminalApi.create(workspacePath ?? "");
      sessionRef.current = res.id;
      setSessionId(res.id);

      const term = new Terminal({
        fontSize: 12,
        fontFamily: "var(--font-mono)",
        scrollback: 2000,
        cursorBlink: true,
        theme: readTerminalTheme(),
      });
      const fit = new FitAddon();
      term.loadAddon(fit);
      const container = containerRef.current;
      if (!container) return;
      container.innerHTML = "";
      term.open(container);
      // 键盘流直写 PTY（含回车 \r、Ctrl+C \x03 等控制字符）。
      term.onData((data) => {
        if (sessionRef.current) void terminalApi.write(sessionRef.current, data);
      });
      try {
        fit.fit();
      } catch {
        /* 容器尚未完成布局时忽略 */
      }
      termRef.current = term;
      fitRef.current = fit;
      term.focus();
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, [workspacePath]);

  // 挂载时创建会话；卸载时关闭会话并释放 xterm。
  useEffect(() => {
    void startSession();
    return () => {
      if (sessionRef.current) void terminalApi.close(sessionRef.current);
      sessionRef.current = null;
      termRef.current?.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 亮/暗主题切换时同步 xterm 配色（data-theme 属性变化触发）。
  useEffect(() => {
    const observer = new MutationObserver(() => {
      if (termRef.current) termRef.current.options.theme = readTerminalTheme();
    });
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    return () => observer.disconnect();
  }, []);

  // 轮询读取输出（原始 ANSI 序列直接写入 xterm，由终端模拟器解释）。
  useEffect(() => {
    if (!sessionId) return;
    let cancelled = false;
    const timer = setInterval(async () => {
      if (!sessionRef.current || exitedRef.current) return;
      try {
        const res = await terminalApi.read(sessionRef.current);
        if (cancelled) return;
        if (res.output) termRef.current?.write(res.output);
        if (res.status === "exited") {
          exitedRef.current = true;
          termRef.current?.write("\r\n\x1b[90m[进程已退出，关闭终端标签重新打开可新建会话]\x1b[0m\r\n");
        }
      } catch {
        /* 会话可能已关闭 */
      }
    }, 300);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [sessionId]);

  // 容器尺寸变化时同步 fit，并把新尺寸推送给 PTY（程序据此感知终端宽度）。
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const observer = new ResizeObserver(() => {
      try {
        fitRef.current?.fit();
        const id = sessionRef.current;
        const { cols, rows } = termRef.current ?? { cols: 0, rows: 0 };
        if (id && cols > 0 && rows > 0) void terminalApi.resize(id, cols, rows);
      } catch {
        /* 尺寸未就绪时忽略 */
      }
    });
    observer.observe(container);
    return () => observer.disconnect();
  }, [sessionId]);

  return (
    <div className="flex h-full min-h-0 flex-col bg-[var(--terminal-bg)] text-[var(--terminal-text)]">
      <div className="relative min-h-0 flex-1">
        {loading && (
          <div className="absolute inset-0 grid place-items-center text-12 text-[var(--terminal-text-muted)]">
            正在启动终端…
          </div>
        )}
        {error && (
          <div className="absolute inset-0 grid place-items-center px-4 text-center text-12 text-[var(--color-error)]">
            启动失败：{error}
          </div>
        )}
        {!loading && !error && <div ref={containerRef} className="absolute inset-0 p-1" />}
      </div>
    </div>
  );
}
