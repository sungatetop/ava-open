import React from "react";

interface ErrorBoundaryProps {
  /** 捕获到渲染期异常时的兜底 UI（入参为捕获的 Error）。 */
  fallback: (error: Error) => React.ReactNode;
  children: React.ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
}

/**
 * 渲染期异常兜底：捕获子树抛出的渲染错误（如第三方渲染器 KaTeX/Mermaid 的
 * 未预期异常），避免单个内容块异常导致整页布局被破坏。ErrorBoundary 必须是
 * class 组件（React 官方能力，无 Hooks 等价物）。
 */
export class ErrorBoundary extends React.Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error) {
    console.error("[ErrorBoundary] 子树渲染失败:", error);
  }

  render() {
    if (this.state.error) {
      return this.props.fallback(this.state.error);
    }
    return this.props.children;
  }
}
