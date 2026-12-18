import { useEffect, useRef, useState } from "react";
import { MotionConfig } from "framer-motion";
import { AppShell } from "./app/AppShell";
import { AppRoutes } from "./app/routes";
import { useTheme } from "./hooks/useTheme";
import { useChatTypographyApply } from "./hooks/useChatTypography";
import { useAppViewStore } from "./store/appViewStore";
import { useChatStore } from "./store/chatStore";
import { useToastStore } from "./store/toastStore";
import { useAuthStore } from "./store/authStore";
import { ToastContainer } from "./components/common/Toast";
import { TitleBar } from "./components/layout/TitleBar";
import { NotificationCenter } from "./components/notification/NotificationCenter";
import { AuthPage } from "./components/auth/AuthPage";
import { StartupSplash } from "./components/startup/StartupSplash";
import { OnboardingModal } from "./components/onboarding/OnboardingModal";
import {
  ONBOARDING_VERSION,
  getOnboardingRecord,
  useOnboardingStore,
} from "./store/onboardingStore";
import { useStartupUpdateCheck } from "./hooks/useUpdater";
import { registerBrowserDispatchForwarding } from "./utils/browserCommandHandler";
import { useCloseConfirmation } from "./hooks/useCloseConfirmation";
import { Modal } from "./components/common/Modal";
import { SettingsTab } from "./types/ui";

function App() {
  const { preference, setTheme } = useTheme();
  // 恢复对话排版偏好（字号/字体/栏宽），与主题切换同机制
  useChatTypographyApply();
  const currentView = useAppViewStore((state) => state.currentView);
  const setCurrentView = useAppViewStore((state) => state.setCurrentView);
  const initChat = useChatStore((state) => state.initChat);
  const { toasts, removeToast } = useToastStore();
  const [sidebarWidth, setSidebarWidth] = useState(280);
  // 初始宽度收敛到 640：默认更偏对话区，画布由用户按需拖宽（分隔线已有常驻握把提示）。
  const [canvasWidth, setCanvasWidth] = useState(640);
  const [settingsActiveTab, setSettingsActiveTab] = useState<SettingsTab>("model");
  const [isSidebarCollapsed, setIsSidebarCollapsed] = useState(false);

  // 账号体系：恢复登录态
  const checking = useAuthStore((state) => state.checking);
  const user = useAuthStore((state) => state.user);
  const initAuthSafe = useAuthStore((state) => state.init);

  useEffect(() => {
    initAuthSafe();
  }, [initAuthSafe]);

  // 初始化会话（仅登录后）
  useEffect(() => {
    if (!checking && user) {
      initChat();
    }
  }, [checking, user, initChat]);

  // 登录 / 切号后统一落到对话页（UX 报告 N-3）：currentView 与 settingsActiveTab
  // 是模块级 / 组件内状态，登出不重置会继承上一账号「设置 → 个人中心」的落点。
  const activeUserId = user?.id ?? null;
  const viewOwnerRef = useRef<string | null>(null);
  useEffect(() => {
    if (viewOwnerRef.current === activeUserId) return;
    viewOwnerRef.current = activeUserId;
    if (!activeUserId) return;
    setCurrentView("chat");
    setSettingsActiveTab("model");
  }, [activeUserId, setCurrentView]);

  // 首次使用引导：仅在认证恢复完成且存在用户后判定；
  // 按「本设备 + 账号 + 引导版本」持久化，切换账号/登出时关闭过期实例。
  const openOnboarding = useOnboardingStore((s) => s.openFor);
  const closeOnboarding = useOnboardingStore((s) => s.close);
  useEffect(() => {
    if (checking) return;
    if (!user) {
      closeOnboarding();
      return;
    }
    const active = useOnboardingStore.getState();
    if (active.open && active.ownerId !== user.id) {
      closeOnboarding();
    }
    const record = getOnboardingRecord(user.id);
    if (!record || record.version < ONBOARDING_VERSION) {
      openOnboarding(user.id, "auto");
    }
  }, [checking, user, openOnboarding, closeOnboarding]);

  // 登录后静默检查一次应用更新（桌面端）
  useStartupUpdateCheck(!checking && Boolean(user));

  // 悬浮窗跨窗口协作（§5.9）：总管家信箱条目点击 → 主窗口切换到对应 worker 会话。
  // 纯浏览器访问 Vite dev server 时无 Tauri 运行时，listen 会抛 transformCallback
  // TypeError（未捕获 rejection）；此处按 __TAURI_INTERNALS__ 跳过（UX 报告 P1-3）。
  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
    let unlisten: (() => void) | undefined;
    void import("@tauri-apps/api/event").then(({ listen }) =>
      listen<{ sessionId: string }>("butler:open-session", (event) => {
        void useChatStore.getState().switchSession(event.payload.sessionId);
        setCurrentView("chat");
      }),
    ).then((fn) => {
      unlisten = fn;
    }).catch(() => {});
    return () => unlisten?.();
  }, [setCurrentView]);

  // 悬浮窗跨窗口协作（UX 评审 P0-1）：管家装配失败（未配置模型）→ 状态条
  // 「前往设置」委托主窗口打开模型设置 tab。
  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
    let unlisten: (() => void) | undefined;
    void import("@tauri-apps/api/event").then(({ listen }) =>
      listen("butler:open-settings", () => {
        useAppViewStore.getState().openSettingsTab("model");
      }),
    ).then((fn) => {
      unlisten = fn;
    }).catch(() => {});
    return () => unlisten?.();
  }, []);

  // 悬浮窗跨窗口协作（管家组队阶段 B）：团队卡「打开团队」→ 主窗口切到
  // 智能体团队视图并选中该团队（appViewStore.openTeamSession）。
  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
    let unlisten: (() => void) | undefined;
    void import("@tauri-apps/api/event").then(({ listen }) =>
      listen<{ teamId: string }>("butler:open-team", (event) => {
        useAppViewStore.getState().openTeamSession(event.payload.teamId);
      }),
    ).then((fn) => {
      unlisten = fn;
    }).catch(() => {});
    return () => unlisten?.();
  }, []);

  // 内置浏览器命令跨窗口委托：悬浮窗（label=butler）没有浏览器能力，收到的
  // browser_cmd 会转发到主窗口，这里注册主窗口侧的接收与就地执行。
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void registerBrowserDispatchForwarding().then((fn) => {
      unlisten = fn;
    });
    return () => unlisten?.();
  }, []);

  // 通知中心 ava://settings/<tab> 跳转：消费挂起的目标 tab（定位后清空）。
  const pendingSettingsTab = useAppViewStore((s) => s.pendingSettingsTab);
  const clearPendingSettingsTab = useAppViewStore((s) => s.clearPendingSettingsTab);
  useEffect(() => {
    if (!pendingSettingsTab) return;
    setSettingsActiveTab(pendingSettingsTab);
    clearPendingSettingsTab();
  }, [pendingSettingsTab, clearPendingSettingsTab]);

  // 桌面端关闭确认：拦截窗口关闭，询问「最小化到托盘 / 退出」（支持不再询问）
  const {
    confirmOpen,
    runningCount,
    remember,
    setRemember,
    minimizeToTray,
    confirmExit,
    cancelExit,
  } = useCloseConfirmation();

  // reducedMotion="user"：系统开启"减少动态效果"时自动降级所有 framer-motion 动画
  return (
    <MotionConfig reducedMotion="user">
      {/* 无边框窗口：自绘标题栏置顶（启动恢复期由全窗口 Splash 代替），业务分支占满剩余高度 */}
      <div className="flex h-[100dvh] w-full flex-col overflow-hidden bg-[var(--color-bg-app)] text-[var(--color-text-primary)] theme-transition">
        {!checking && (
          <TitleBar
            isSidebarCollapsed={isSidebarCollapsed}
            onToggleSidebar={user ? () => setIsSidebarCollapsed((v) => !v) : undefined}
            onOpenSettings={user ? () => setCurrentView("settings") : undefined}
          >
            {user ? <NotificationCenter /> : null}
          </TitleBar>
        )}
        {checking ? (
          // 认证恢复期：同视觉 Splash 接管静态首绘，展示真实阶段（不等待会话数据）
          <StartupSplash status="正在恢复登录状态…" />
        ) : !user ? (
          <>
            <AuthPage />
            <ToastContainer toasts={toasts} removeToast={removeToast} />
          </>
        ) : (
          <>
            <AppShell
              currentView={currentView}
              themePref={preference}
              onSetTheme={setTheme}
              setCurrentView={setCurrentView}
              setSidebarWidth={setSidebarWidth}
              sidebarWidth={sidebarWidth}
              settingsActiveTab={settingsActiveTab}
              setSettingsActiveTab={setSettingsActiveTab}
              isSidebarCollapsed={isSidebarCollapsed}
              onOpenSettingsTab={(tab) => {
                setSettingsActiveTab(tab);
                setCurrentView("settings");
              }}
            >
              <AppRoutes
                currentView={currentView}
                canvasWidth={canvasWidth}
                setCanvasWidth={setCanvasWidth}
                settingsActiveTab={settingsActiveTab}
                isSidebarCollapsed={isSidebarCollapsed}
                onToggleSidebar={() => setIsSidebarCollapsed(!isSidebarCollapsed)}
              />
            </AppShell>
            <ToastContainer toasts={toasts} removeToast={removeToast} />
          </>
        )}
      </div>
      {/* 首次使用分步引导（登录后自动弹出；设置 → 个人中心可手动重进） */}
      <OnboardingModal />
      {/* 桌面端关闭确认：询问「最小化到托盘 / 退出」，支持不再询问 */}
      <Modal
        isOpen={confirmOpen}
        onClose={cancelExit}
        title="关闭 Ava"
        type="confirm"
        size="sm"
        message={
          runningCount > 0
            ? `有 ${runningCount} 个会话正在进行，关闭窗口将中断当前任务。请选择操作：`
            : "请选择关闭窗口后的操作："
        }
        confirmText="退出"
        onConfirm={confirmExit}
        secondaryConfirmText="最小化到托盘"
        onSecondaryConfirm={minimizeToTray}
      >
        <label className="mt-1 flex items-center gap-2 text-xs text-[var(--color-text-secondary)] select-none">
          <input
            type="checkbox"
            checked={remember}
            onChange={(e) => setRemember(e.target.checked)}
            className="accent-[var(--color-accent)]"
          />
          不再询问，下次关闭时按此操作执行
        </label>
      </Modal>
    </MotionConfig>
  );
}

export default App;
