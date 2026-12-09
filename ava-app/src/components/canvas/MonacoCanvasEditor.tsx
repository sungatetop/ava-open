import { useEffect, useMemo, useState } from "react";
import Editor, { DiffEditor } from "@monaco-editor/react";
import type { BeforeMount, OnMount } from "@monaco-editor/react";

interface MonacoCanvasEditorProps {
  value?: string;
  original?: string;
  modified?: string;
  language?: string;
  readOnly?: boolean;
  isDiff?: boolean;
  onChange?: (value: string) => void;
}

const languageByExtension: Record<string, string> = {
  cjs: "javascript",
  css: "css",
  go: "go",
  htm: "html",
  html: "html",
  java: "java",
  js: "javascript",
  json: "json",
  jsx: "javascript",
  md: "markdown",
  mjs: "javascript",
  py: "python",
  rs: "rust",
  sql: "sql",
  ts: "typescript",
  tsx: "typescript",
  txt: "plaintext",
  vue: "html",
  yaml: "yaml",
  yml: "yaml",
};

function getCurrentTheme() {
  return document.documentElement.getAttribute("data-theme") === "dark"
    ? "ava-dark"
    : "ava-light";
}

function resolveLanguage(language?: string) {
  if (!language) return "plaintext";
  const normalized = language.replace(/^\./, "").toLowerCase();
  return languageByExtension[normalized] || normalized || "plaintext";
}

/* eslint-disable ava-style/no-raw-hex -- Monaco 代码编辑器主题配色（代码工作面，slate 家族，见 design-tokens.css 灰阶分区约定） */
const defineThemes: BeforeMount = (monaco) => {
  monaco.editor.defineTheme("ava-light", {
    base: "vs",
    inherit: true,
    rules: [],
    colors: {
      "editor.background": "#ffffff",
      "editor.foreground": "#0f172a",
      "editor.lineHighlightBackground": "#f8fafc",
      "editorLineNumber.foreground": "#94a3b8",
      "editor.selectionBackground": "#dbeafe",
      "diffEditor.insertedTextBackground": "#dcfce780",
      "diffEditor.removedTextBackground": "#fee2e280",
    },
  });

  monaco.editor.defineTheme("ava-dark", {
    base: "vs-dark",
    inherit: true,
    rules: [],
    colors: {
      "editor.background": "#0f172a",
      "editor.foreground": "#e2e8f0",
      "editor.lineHighlightBackground": "#111c2f",
      "editorLineNumber.foreground": "#64748b",
      "editor.selectionBackground": "#3730a3",
      "diffEditor.insertedTextBackground": "#064e3b80",
      "diffEditor.removedTextBackground": "#7f1d1d80",
    },
  });
};
/* eslint-enable ava-style/no-raw-hex */

/**
 * 基于 Monaco 的重型代码编辑器。
 * - isDiff 时使用 DiffEditor（original/modified 对比）；
 * - 否则为普通编辑器（code/react 只读预览，或可编辑）。
 * 主题跟随全局 data-theme 切换（亮/暗）。
 */
export function MonacoCanvasEditor({
  value = "",
  original = "",
  modified,
  language,
  readOnly = false,
  isDiff = false,
  onChange,
}: MonacoCanvasEditorProps) {
  const [theme, setTheme] = useState(getCurrentTheme);
  const resolvedLanguage = useMemo(() => resolveLanguage(language), [language]);

  useEffect(() => {
    const observer = new MutationObserver(() => setTheme(getCurrentTheme()));
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });
    return () => observer.disconnect();
  }, []);

  const handleMount: OnMount = (editor) => {
    editor.layout();
  };

  const options = {
    automaticLayout: true,
    fontFamily: "var(--font-mono)",
    fontSize: 13,
    lineHeight: 21,
    minimap: { enabled: false },
    readOnly,
    renderLineHighlight: "line" as const,
    scrollBeyondLastLine: false,
    wordWrap: "on" as const,
  };

  return (
    <div className="h-full min-h-0 overflow-hidden border border-[var(--glass-border)] bg-[var(--color-bg-app)] theme-transition">
      {isDiff ? (
        <DiffEditor
          beforeMount={defineThemes}
          height="100%"
          language={resolvedLanguage}
          modified={modified ?? value}
          original={original}
          options={{
            ...options,
            readOnly: true,
            renderSideBySide: false,
            originalEditable: false,
          }}
          theme={theme}
        />
      ) : (
        <Editor
          beforeMount={defineThemes}
          height="100%"
          language={resolvedLanguage}
          onChange={(nextValue) => onChange?.(nextValue ?? "")}
          onMount={handleMount}
          options={options}
          theme={theme}
          value={value}
        />
      )}
    </div>
  );
}
