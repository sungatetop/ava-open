import React from "react";
import { isImageAvatar } from "../../../constants/userAvatars";
import { HELP_DOC_URL, openExternal } from "../../../constants/helpDoc";
import {
  User,
  Brain,
  MessageCircle,
  Settings,
  LifeBuoy,
  LogOut,
  ChevronRight,
  Moon,
  Sun,
  Monitor,
  Smartphone,
  Download,
  AlertCircle,
  RotateCcw,
  Loader2,
} from "lucide-react";
import { Tooltip } from "../../common/Tooltip";
import { PopoverPanel } from "../../common/PopoverPanel";
import { ChannelQuickConnect } from "../../settings/channel/ChannelQuickConnect";
import { useAuthStore } from "../../../store/authStore";
import { useToastStore } from "../../../store/toastStore";
import { apiErrorMessage } from "../../../api/client";
import { useUpdateStore, inTauri } from "../../../store/updateStore";
import type { SettingsTab } from "../../../types/ui";
import type { ThemePreference } from "../../../hooks/useTheme";

/** 侧边栏用户栏 + 上拉菜单：账号入口、主题三态、连接 IM、设置、帮助、软件更新、退出登录。 */
export function SidebarUserMenu({
  themePref,
  onSetTheme,
  onOpenSettingsTab,
  onOpenSettings,
  channelCount,
}: {
  themePref: ThemePreference;
  onSetTheme: (t: ThemePreference) => void;
  /** 打开设置并定位到指定 tab（账户卡 → 个人中心等）。 */
  onOpenSettingsTab?: (tab: SettingsTab) => void;
  /** 打开设置主页（菜单「设置」项）。 */
  onOpenSettings: () => void;
  /** 已接入的消息渠道数（「连接 IM」行右侧计数）。 */
  channelCount: number;
}) {
  // 账号信息与登出
  const user = useAuthStore((state) => state.user);
  const logout = useAuthStore((state) => state.logout);

  const [userMenuOpen, setUserMenuOpen] = React.useState(false);
  // 渠道快捷连接弹窗（手机 icon 入口）
  const [channelQuickOpen, setChannelQuickOpen] = React.useState(false);

  // 软件更新入口（面板「设置」下方常驻；浏览器环境 updater 不可用，隐藏）
  const updateStatus = useUpdateStore((s) => s.status);
  const updateAvailable = useUpdateStore((s) => s.available);
  const updateProgress = useUpdateStore((s) => s.progress);
  const updateNeedsRestart = useUpdateStore((s) => s.needsRestart);
  const updateError = useUpdateStore((s) => s.error);
  const updateRawError = useUpdateStore((s) => s.rawError);
  const downloadAndInstall = useUpdateStore((s) => s.downloadAndInstall);
  const restartApp = useUpdateStore((s) => s.restartApp);
  const updaterVisible = inTauri();
  const updatePercent =
    updateProgress.total && updateProgress.total > 0
      ? Math.min(100, Math.round((updateProgress.downloaded / updateProgress.total) * 100))
      : 0;

  return (
    <div className="relative mt-2 shrink-0 border-t border-[var(--color-border-default)] px-2 pt-2">
      <div
        onClick={() => setUserMenuOpen((v) => !v)}
        className="flex w-full cursor-pointer select-none items-center gap-2 rounded-md px-1 py-1 transition-colors hover:bg-[var(--color-bg-hover)]"
      >
        <Tooltip content="用户菜单" side="top" wrapperClassName="flex min-w-0 flex-1 items-center gap-2">
          <div className="flex min-w-0 flex-1 items-center gap-2">
            {isImageAvatar(user?.avatar) ? (
              <img
                src={user?.avatar ?? undefined}
                alt="用户头像"
                className="h-8 w-8 shrink-0 rounded-full object-cover"
              />
            ) : (
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-[var(--color-accent-subtle)] text-sm font-semibold text-[var(--color-accent)]">
                {(user?.nickname || user?.username || "A").slice(0, 1).toUpperCase()}
              </div>
            )}
            <div className="min-w-0 flex-1 text-left">
              <div className="truncate text-13 font-medium text-[var(--color-text-primary)]">
                {user?.nickname || user?.username}
              </div>
              <div className="truncate text-11 text-[var(--color-text-tertiary)]">
                {user?.role === "admin" ? "管理员" : "用户"}
                {user?.status === "disabled" ? " · 已禁用" : ""}
              </div>
            </div>
          </div>
        </Tooltip>
        <Tooltip content="连接消息渠道" side="top">
          <button
            onClick={(e) => {
              e.stopPropagation();
              setChannelQuickOpen(true);
            }}
            aria-label="连接消息渠道"
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            <Smartphone size={15} />
          </button>
        </Tooltip>
      </div>

      {userMenuOpen && (
        <div className="fixed inset-0 z-[var(--z-dropdown-backdrop)]" onClick={() => setUserMenuOpen(false)} />
      )}
      <PopoverPanel
        open={userMenuOpen}
        dir="up"
        className="absolute bottom-full left-0 right-0 z-[var(--z-dropdown)] mb-2 flex max-h-[420px] flex-col overflow-hidden rounded-lg bg-[var(--color-bg-panel)] p-2.5 shadow-[var(--shadow-xl)]"
      >
        {/* 内层滚动容器：菜单项过多时在面板内滚动，避免底部被外层 overflow-hidden 裁切 */}
        <div className="min-h-0 overflow-y-auto custom-scrollbar">
          {/* 头部：头像 + 昵称 + UID */}
          <div className="flex items-center gap-3 px-1.5 pb-3 pt-1.5">
            {isImageAvatar(user?.avatar) ? (
              <img
                src={user?.avatar ?? undefined}
                alt="用户头像"
                className="h-10 w-10 shrink-0 rounded-md object-cover"
              />
            ) : (
              <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-base font-semibold text-[var(--color-accent)]">
                {(user?.nickname || user?.username || "A").slice(0, 1).toUpperCase()}
              </div>
            )}
            <div className="min-w-0">
              <div className="truncate text-14 font-semibold text-[var(--color-text-primary)]">
                {user?.nickname || user?.username}
              </div>
              <div className="mt-0.5 truncate text-11 text-[var(--color-text-tertiary)]">
                {user?.id ? `UID：${user.id}` : user?.username}
              </div>
            </div>
          </div>

          {/* 账户卡：仅保留「个人账号」，点击跳转个人中心 */}
          <div className="mb-1 p-0.5">
            <button
              onClick={() => {
                setUserMenuOpen(false);
                onOpenSettingsTab?.("user");
              }}
              className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-active)]"
            >
              <User size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
              <span className="min-w-0 flex-1 text-left">个人账号</span>
              <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
            </button>

            {/* 记忆：跨会话持久记忆管理（系统级 + 项目级） */}
            <button
              onClick={() => {
                setUserMenuOpen(false);
                onOpenSettingsTab?.("memory");
              }}
              className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-active)]"
            >
              <Brain size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
              <span className="min-w-0 flex-1 text-left">记忆</span>
              <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
            </button>
          </div>

          {/* 主题三态分段控件 */}
          <div className="flex items-center gap-2.5 rounded-sm px-2 py-1.5">
            <Sun size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
            <span className="min-w-0 flex-1 text-13 text-[var(--color-text-primary)]">主题</span>
            <div className="flex items-center gap-0.5 rounded-full bg-[var(--color-bg-active)] p-0.5">
              {(
                [
                  { key: "dark", icon: <Moon size={13} />, label: "深色" },
                  { key: "light", icon: <Sun size={13} />, label: "浅色" },
                  { key: "system", icon: <Monitor size={13} />, label: "跟随系统" },
                ] as const
              ).map((opt) => (
                <Tooltip key={opt.key} content={opt.label} side="top">
                  <button
                    onClick={() => onSetTheme(opt.key)}
                    aria-label={opt.label}
                    className={`flex h-[22px] w-6 items-center justify-center rounded-full transition-colors ${
                      themePref === opt.key
                        ? "bg-[var(--color-accent)] text-[var(--color-bg-panel)]"
                        : "text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
                    }`}
                  >
                    {opt.icon}
                  </button>
                </Tooltip>
              ))}
            </div>
          </div>

          {/* 连接 IM：绿点 + 已接入数 */}
          <button
            onClick={() => {
              setUserMenuOpen(false);
              setChannelQuickOpen(true);
            }}
            className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <MessageCircle size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
            <span className="min-w-0 flex-1 text-left">连接 IM</span>
            <span className="flex items-center gap-1.5 text-12 text-[var(--color-text-secondary)]">
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-success)]" />
              已接入 {channelCount}
            </span>
            <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
          </button>

          {/* 设置 */}
          <button
            onClick={() => {
              onOpenSettings();
              setUserMenuOpen(false);
            }}
            className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <Settings size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
            <span className="min-w-0 flex-1 text-left">设置</span>
            <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
          </button>

          {/* 使用说明：外链打开在线帮助文档（系统浏览器） */}
          <button
            onClick={() => {
              setUserMenuOpen(false);
              openExternal(HELP_DOC_URL);
            }}
            className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)]"
          >
            <LifeBuoy size={15} className="shrink-0 text-[var(--color-text-secondary)]" />
            <span className="min-w-0 flex-1 text-left">使用说明</span>
            <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
          </button>

          {/* 软件更新：常驻入口，行内展示状态并完成操作（浏览器环境隐藏） */}
          {updaterVisible && (
            <Tooltip
              content={
                updateStatus === "available"
                  ? "下载并安装更新"
                  : updateStatus === "error"
                    ? updateRawError
                      ? `${updateError}（详细信息：${updateRawError}）`
                      : updateError
                    : ""
              }
              variant="multiline"
              disabled={updateStatus !== "available" && updateStatus !== "error"}
              side="top"
              wrapperClassName="block w-full"
            >
              <button
                onClick={() => {
                  if (updateStatus === "downloaded" || updateNeedsRestart) {
                    void restartApp();
                  } else if (updateStatus === "available" || (updateStatus === "error" && updateAvailable)) {
                    void downloadAndInstall();
                  } else if (updateStatus !== "downloading" && updateStatus !== "installing" && updateStatus !== "checking") {
                    void useUpdateStore.getState().checkForUpdate();
                  }
                }}
                disabled={updateStatus === "downloading" || updateStatus === "installing" || updateStatus === "checking"}
                className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:cursor-default disabled:hover:bg-transparent"
              >
              {updateStatus === "downloading" || updateStatus === "installing" || updateStatus === "checking" ? (
                <Loader2 size={15} className="shrink-0 animate-spin text-[var(--color-accent)]" />
              ) : updateStatus === "downloaded" || updateNeedsRestart ? (
                <RotateCcw size={15} className="shrink-0 text-[var(--color-accent)]" />
              ) : updateStatus === "error" ? (
                <AlertCircle size={15} className="shrink-0 text-[var(--color-error)]" />
              ) : (
                <Download
                  size={15}
                  className={`shrink-0 ${
                    updateStatus === "available"
                      ? "text-[var(--color-accent)]"
                      : "text-[var(--color-text-secondary)]"
                  }`}
                />
              )}
              <span className="min-w-0 flex-1 text-left">
                {updateStatus === "checking"
                  ? "检查更新中"
                  : updateStatus === "downloading"
                    ? "下载更新中"
                    : updateStatus === "installing"
                      ? "正在安装更新"
                      : updateStatus === "downloaded" || updateNeedsRestart
                        ? "重启后生效"
                        : updateStatus === "error"
                          ? updateNeedsRestart
                            ? "更新未完成"
                            : "更新检查失败"
                          : "软件更新"}
              </span>
              <span
                className={`shrink-0 text-12 ${
                  updateStatus === "idle" ? "text-[var(--color-accent)]" : "text-[var(--color-text-tertiary)]"
                }`}
              >
                {updateStatus === "idle"
                  ? "检查更新"
                  : updateStatus === "checking"
                    ? "请稍候"
                    : updateStatus === "downloading"
                      ? `${updatePercent}%`
                      : updateStatus === "installing"
                        ? "安装中"
                        : updateStatus === "downloaded" || updateNeedsRestart
                          ? "重启应用"
                          : updateStatus === "error"
                            ? updateNeedsRestart
                              ? "重启应用"
                              : "重试"
                            : updateStatus === "upToDate"
                              ? "已是最新"
                              : updateAvailable
                                ? `v${updateAvailable.version}`
                                : ""}
              </span>
              <ChevronRight size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
              </button>
            </Tooltip>
          )}

          <div className="my-1 border-t border-[var(--color-border-default)]" />

          {/* 退出登录 */}
          <button
            onClick={() => {
              setUserMenuOpen(false);
              logout().catch((err) => {
                // 登出守卫 409（用户级数据隔离阶段四）：仍有会话运行被后端拒绝，
                // 保持登录态并提示先停止会话。
                useToastStore.getState().addToast("error", "登出失败", apiErrorMessage(err));
              });
            }}
            className="flex w-full items-center gap-2.5 rounded-sm px-2 py-2 text-13 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
          >
            <LogOut size={15} className="shrink-0 text-[var(--color-text-tertiary)]" />
            <span className="min-w-0 flex-1 text-left">退出登录</span>
          </button>
        </div>
      </PopoverPanel>

      {/* 渠道快捷连接弹窗（手机 icon 入口） */}
      <ChannelQuickConnect isOpen={channelQuickOpen} onClose={() => setChannelQuickOpen(false)} />
    </div>
  );
}
