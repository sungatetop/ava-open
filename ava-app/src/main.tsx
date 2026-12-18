// 样式必须先于 App 求值：constants/motion.ts 在模块求值时从 CSS 变量读取动效时长/曲线
// （ADR-015 D1），若 index.css 晚于 App 导入，dev 下会读到尚未注入的空值而退回硬编码兜底。
import "./index.css";
import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ButlerWindow } from "./components/butler/ButlerWindow";
import { CuaPreviewWindow } from "./components/cua/CuaPreviewWindow";
import { ErrorBoundary } from "./components/common/ErrorBoundary";

// 禁用 Tauri webview 默认右键菜单（含“检查/开发者工具”等）。
// 应用内需要右键菜单的地方（如文件树）用自定义菜单，不依赖浏览器默认菜单。
window.addEventListener("contextmenu", (e) => e.preventDefault());

// 多窗口分流（§5.9）：butler 悬浮窗由 tauri 静态声明（label=butler，
// url 带 ?window=butler），加载同一前端 bundle 但只渲染悬浮窗壳；
// 主窗口走完整 App。
const windowKind = new URLSearchParams(window.location.search).get("window");

/** 根级渲染兜底（最后一道防线）：内层异常已被 Markdown / MessageItem /
 *  CanvasView 等局部 ErrorBoundary 拦截，到达这里的异常不再有更小边界，
 *  展示全屏错误页 + 重载入口，避免白屏且无恢复手段。 */
function RootFallback({ error }: { error: Error }) {
  return (
    <div className="flex h-screen flex-col items-center justify-center gap-3 bg-[var(--color-bg-app)] p-6 text-center text-[var(--color-text-primary)]">
      <p className="text-sm font-medium text-[var(--color-text-secondary)]">界面渲染出现异常</p>
      <p className="max-w-[480px] break-all text-12 text-[var(--color-text-tertiary)]">{error.message}</p>
      <button
        type="button"
        onClick={() => window.location.reload()}
        className="mt-2 rounded-sm border border-[var(--color-border-default)] px-4 py-1.5 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        重新加载
      </button>
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary fallback={(err) => <RootFallback error={err} />}>
      {windowKind === "butler" ? (
        <ButlerWindow />
      ) : windowKind === "cua-preview" ? (
        <CuaPreviewWindow />
      ) : (
        <App />
      )}
    </ErrorBoundary>
  </React.StrictMode>,
);
