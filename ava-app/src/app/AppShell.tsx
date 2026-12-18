import { motion } from "framer-motion";
import { ReactNode, useEffect } from "react";
import { Sidebar } from "../components/layout/Sidebar";
import { SettingsSidebar } from "../components/settings/SettingsSidebar";
import { GlobalOverlay } from "./GlobalOverlay";
import { ConnectionBanner } from "../components/common/ConnectionBanner";
import { View, SettingsTab } from "../types/ui";
import type { ThemePreference } from "../hooks/useTheme";

interface AppShellProps {
  children: ReactNode;
  currentView: View;
  themePref: ThemePreference;
  onSetTheme: (t: ThemePreference) => void;
  setCurrentView: (view: View) => void;
  setSidebarWidth: (width: number) => void;
  sidebarWidth: number;
  settingsActiveTab?: SettingsTab;
  setSettingsActiveTab?: (tab: SettingsTab) => void;
  isSidebarCollapsed: boolean;
  /** 打开设置并定位到指定 tab（用户面板账户卡 → 个人中心）。 */
  onOpenSettingsTab?: (tab: SettingsTab) => void;
}
export function AppShell({
  children,
  currentView,
  themePref,
  onSetTheme,
  setCurrentView,
  setSidebarWidth,
  sidebarWidth,
  settingsActiveTab,
  setSettingsActiveTab,
  isSidebarCollapsed,
  onOpenSettingsTab,
}: AppShellProps) {
  // 全局拖拽兜底：拦截未被子组件处理的文件拖放，避免 WebView2 直接导航打开文件。
  // 输入框等拖放目标在自身 handler 内 preventDefault，冒泡到这里的重复拦截无副作用。
  useEffect(() => {
    const prevent = (e: DragEvent) => e.preventDefault();
    window.addEventListener("dragover", prevent);
    window.addEventListener("drop", prevent);
    return () => {
      window.removeEventListener("dragover", prevent);
      window.removeEventListener("drop", prevent);
    };
  }, []);
  return (
    <div className="relative flex min-h-0 flex-1 w-full flex-col overflow-hidden bg-[var(--color-bg-app)] text-[var(--color-text-primary)] theme-transition">
      <motion.div
        initial={{ opacity: 0 }}
        animate={{ opacity: 1 }}
        className="flex min-h-0 flex-1 overflow-hidden bg-[var(--color-bg-app)]"
      >
        {currentView === "settings" ? (
          <SettingsSidebar
            setCurrentView={setCurrentView}
            activeTab={settingsActiveTab || "model"}
            setActiveTab={setSettingsActiveTab || (() => {})}
          />
        ) : (
          <Sidebar
            currentView={currentView}
            setCurrentView={setCurrentView}
            width={sidebarWidth}
            setWidth={setSidebarWidth}
            isCollapsed={isSidebarCollapsed}
            themePref={themePref}
            onSetTheme={onSetTheme}
            onOpenSettingsTab={onOpenSettingsTab}
          />
        )}

        <main className="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
          <div className="relative z-0 flex-1 overflow-hidden min-h-0">{children}</div>
          {/* 服务断连横幅（B-2 错误可见性）：主区顶部覆盖条，重连成功自动消失 */}
          <ConnectionBanner />
          {/* 全局浮窗层：路由之上的独立 overlay，不参与任何视图布局 */}
          <GlobalOverlay />
        </main>
      </motion.div>
    </div>
  );
}
