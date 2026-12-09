import { useEffect, useRef, useState } from "react";
import {
  User,
  Save,
  Loader2,
  KeyRound,
  Type,
  GraduationCap,
  FolderOpen,
  LogOut,
  Mail,
  Pencil,
  Eye,
  EyeOff,
  Crown,
  CalendarDays,
  AlertCircle,
  ImagePlus,
  Upload,
  RefreshCw,
  X,
  LifeBuoy,
  ExternalLink,
} from "lucide-react";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";
import { useToastStore } from "../../../store/toastStore";
import { useAuthStore } from "../../../store/authStore";
import { useOnboardingStore } from "../../../store/onboardingStore";
import { useChatTypography } from "../../../hooks/useChatTypography";
import { agentsApi } from "../../../api/agents";
import { apiErrorMessage } from "../../../api/client";
import { compressToSquare } from "../../agent/AvatarPicker";
import { isImageAvatar, USER_AVATAR_LIBRARY, userPresetAvatarUrl } from "../../../constants/userAvatars";
import { HELP_DOC_URL, openExternal } from "../../../constants/helpDoc";

interface WorkspacePrefs {
  defaultWorkspace: string;
}

const STORAGE_KEY = "ava.user.workspace";
const DEFAULT_PREFS: WorkspacePrefs = { defaultWorkspace: "" };

/** 表单控件统一样式（与设置面板既有输入风格一致）。 */
const INPUT_CLS =
  "h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]";
const LABEL_CLS = "mb-1 block text-xs font-medium text-[var(--color-text-tertiary)]";

function loadPrefs(): WorkspacePrefs {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) return { ...DEFAULT_PREFS, ...JSON.parse(raw) };
  } catch {
    /* ignore */
  }
  return DEFAULT_PREFS;
}

/** 加入时间格式化（created_at 为 ISO 字符串；解析失败返回 null 不展示）。 */
function formatJoinDate(iso: string): string | null {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return null;
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return `${d.getFullYear()}-${mm}-${dd}`;
}

/** 积分展示格式化移至用量统计页（components/settings/usage/UsageView.tsx）。 */

/** 设置分区卡标题：icon + 标题 + 可选右侧说明胶囊（全卡统一模式）。 */
function SectionHeader({
  icon,
  title,
  hint,
}: {
  icon: React.ReactNode;
  title: string;
  hint?: string;
}) {
  return (
    <div className="mb-4 flex items-center gap-2">
      <h4 className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
        {icon}
        {title}
      </h4>
      {hint && (
        <span className="ml-auto rounded-full bg-[var(--color-bg-active)] px-2 py-px text-11 font-medium text-[var(--color-text-quaternary)]">
          {hint}
        </span>
      )}
    </div>
  );
}

/** 卡片外壳：surface-card（radius-lg + border-subtle，对齐统一卡片语言）。 */
function Section({ children }: { children: React.ReactNode }) {
  return (
    <section className="surface-card p-5">
      {children}
    </section>
  );
}

/** 分段选择：替代原生 select（即时生效偏好项）。 */
function Segmented<T extends string>({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
}) {
  return (
    <div>
      <label className={LABEL_CLS}>{label}</label>
      <div className="flex gap-0.5 rounded-sm bg-[var(--color-bg-active)] p-0.5">
        {options.map((o) => (
          <button
            key={o.value}
            type="button"
            onClick={() => onChange(o.value)}
            className={`h-7 flex-1 truncate rounded-sm px-2 text-12 transition-colors ${
              value === o.value
                ? "bg-[var(--color-bg-panel)] font-semibold text-[var(--color-text-primary)] shadow-[0_1px_3px_rgba(0,0,0,0.10)]"
                : "font-medium text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
            }`}
          >
            {o.label}
          </button>
        ))}
      </div>
    </div>
  );
}

/** 新密码强度：0 无输入 / 1 过短或弱 / 2 中 / 3 强。 */
function pwdStrength(v: string): { level: 0 | 1 | 2 | 3; label: string } {
  if (!v) return { level: 0, label: "—" };
  if (v.length < 6) return { level: 1, label: "过短（至少 6 位）" };
  const kinds = [/[a-z]/, /[A-Z]/, /[0-9]/, /[^a-zA-Z0-9]/].filter((r) => r.test(v)).length;
  if (v.length >= 10 && kinds >= 3) return { level: 3, label: "强" };
  if (kinds >= 2) return { level: 2, label: "中" };
  return { level: 1, label: "弱" };
}

/** 强度条分段填充色（按强度级别着色；0 为未输入占位，不会被选中）。 */
const STRENGTH_FILL: Record<0 | 1 | 2 | 3, string> = {
  0: "bg-transparent",
  1: "bg-[var(--color-error)]",
  2: "bg-[var(--color-warning)]",
  3: "bg-[var(--color-success)]",
};
const STRENGTH_TEXT: Record<0 | 1 | 2 | 3, string> = {
  0: "text-[var(--color-text-quaternary)]",
  1: "text-[var(--color-error)]",
  2: "text-[var(--color-warning)]",
  3: "text-[var(--color-success)]",
};

/** 个人中心：身份概览 + 账户信息（/v1/auth/me）、工作目录与对话排版偏好（本地持久化）。 */
export function UserSettings() {
  const { addToast } = useToastStore();
  const { user, updateProfile, changePassword, logout } = useAuthStore();
  const { typography, update: updateTypography } = useChatTypography();

  const [nickname, setNickname] = useState(user?.nickname ?? "");
  const [avatar, setAvatar] = useState(user?.avatar ?? "");
  const [saving, setSaving] = useState(false);
  const [prefs, setPrefs] = useState<WorkspacePrefs>(loadPrefs);
  // 头像选择器：预设库展开态 + 自定义上传（压缩 512² → /v1/agents/avatars 落盘）
  const [libraryOpen, setLibraryOpen] = useState(false);
  const [uploadingAvatar, setUploadingAvatar] = useState(false);
  const [avatarError, setAvatarError] = useState<string | null>(null);
  const avatarFileRef = useRef<HTMLInputElement>(null);

  // 密码修改
  const [showPwd, setShowPwd] = useState(false);
  const [oldPwd, setOldPwd] = useState("");
  const [newPwd, setNewPwd] = useState("");
  const [changingPwd, setChangingPwd] = useState(false);
  const [oldPwdVisible, setOldPwdVisible] = useState(false);
  const [newPwdVisible, setNewPwdVisible] = useState(false);
  const [pwdFormErr, setPwdFormErr] = useState<string | null>(null);

  // 退出登录确认
  const [logoutConfirm, setLogoutConfirm] = useState(false);
  const [loggingOut, setLoggingOut] = useState(false);

  useEffect(() => {
    setNickname(user?.nickname ?? "");
    setAvatar(user?.avatar ?? "");
  }, [user]);

  // 派生：资料 dirty（邮箱不可修改，只读展示于 Hero，不参与编辑）
  const profileDirty =
    nickname !== (user?.nickname ?? "") || avatar !== (user?.avatar ?? "");

  const handleSaveProfile = async () => {
    setSaving(true);
    try {
      await updateProfile({
        nickname: nickname.trim(),
        avatar: avatar.trim() || undefined,
      });
      addToast("success", "已保存", "个人资料已更新。");
    } catch (err) {
      addToast("error", "保存失败", err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  /** 工作目录偏好写入：localStorage 即时持久化（选择/清除目录时调用，无独立按钮）。 */
  const savePrefs = (next: WorkspacePrefs) => {
    setPrefs(next);
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
    } catch (err) {
      addToast("error", "保存失败", String(err));
    }
  };

  /** 目录选择：桌面端走 Tauri 原生目录选择器（避免手输/粘贴路径），浏览器端给出可读提示。 */
  const handlePickWorkspace = async () => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      addToast("info", "桌面功能", "目录选择器仅在桌面客户端可用");
      return;
    }
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const selected = await open({
        directory: true,
        multiple: false,
        title: "选择默认工作区目录",
      });
      const path = Array.isArray(selected) ? selected[0] : selected;
      if (path) savePrefs({ defaultWorkspace: path });
    } catch (err) {
      addToast("error", "选择失败", err instanceof Error ? err.message : String(err));
    }
  };

  /** 自定义头像上传：压缩为 512² 后经 /v1/agents/avatars 落盘，avatar 存返回的相对 URL。 */
  const handleAvatarFile = async (file: File) => {
    setAvatarError(null);
    setUploadingAvatar(true);
    try {
      const { blob, ext } = await compressToSquare(file, 512);
      const res = await agentsApi.uploadAvatar(blob, ext);
      setAvatar(res.url);
      setLibraryOpen(false);
    } catch (err) {
      setAvatarError(err instanceof Error ? err.message : "头像上传失败");
    } finally {
      setUploadingAvatar(false);
    }
  };

  const handleChangePassword = async () => {
    if (!oldPwd) {
      setPwdFormErr("请输入原密码。");
      return;
    }
    if (newPwd.length < 6) {
      setPwdFormErr("新密码至少 6 位。");
      return;
    }
    setPwdFormErr(null);
    setChangingPwd(true);
    try {
      await changePassword(oldPwd, newPwd);
      addToast("success", "已修改", "密码已更新。");
      setShowPwd(false);
      setOldPwd("");
      setNewPwd("");
      setOldPwdVisible(false);
      setNewPwdVisible(false);
    } catch (err) {
      setPwdFormErr(err instanceof Error ? err.message : String(err));
    } finally {
      setChangingPwd(false);
    }
  };

  const joinDate = user?.created_at ? formatJoinDate(user.created_at) : null;
  const hasImageAvatar = isImageAvatar(avatar);
  const avatarChar = (
    hasImageAvatar ? nickname || user?.username || "A" : avatar || nickname || user?.username || "A"
  )
    .slice(0, 2)
    .toUpperCase();
  const isAdmin = user?.role === "admin";
  const strength = pwdStrength(newPwd);

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-sm bg-[var(--tone-blue-subtle)] text-[var(--tone-blue)]">
            <User size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">个人中心</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              身份概览、账户信息、工作目录与对话排版偏好
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-3xl space-y-5">
          {/* 纵向流式布局：身份（含密码安全）→ 资料 → 工作目录 → 排版 → 引导 */}
          {/* 身份 Hero：头像（hover 编辑遮罩）+ 昵称 + 角色徽章 + 点分隔 meta + 修改密码/登出操作；密码表单行内展开 */}
          <section className="surface-card p-5">
            <div className="flex flex-wrap items-center gap-4">
              <Tooltip content="编辑头像" side="top">
                <button
                  type="button"
                  onClick={() => setLibraryOpen((o) => !o)}
                  aria-label="编辑头像"
                  className="group relative h-16 w-16 shrink-0 rounded-full outline-none focus-visible:shadow-[var(--focus-ring)]"
                >
                  {hasImageAvatar ? (
                    <img
                      src={avatar}
                      alt="用户头像"
                      className="h-full w-full rounded-full object-cover"
                    />
                  ) : (
                    <span className="flex h-full w-full items-center justify-center rounded-full bg-[var(--color-accent-subtle)] text-xl font-semibold text-[var(--color-accent)]">
                      {avatarChar}
                    </span>
                  )}
                  <span className="absolute inset-0 flex flex-col items-center justify-center gap-0.5 rounded-full bg-black/50 text-white opacity-0 transition-opacity duration-150 group-hover:opacity-100">
                    <Pencil size={13} />
                    <span className="text-11 font-medium">编辑</span>
                  </span>
                </button>
              </Tooltip>
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="truncate text-lg font-semibold text-[var(--color-text-primary)]">
                    {nickname || user?.username || "未命名用户"}
                  </span>
                  <span className="truncate text-13 text-[var(--color-text-tertiary)]">
                    @{user?.username ?? "—"}
                  </span>
                  <span
                    className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-11 font-semibold ${
                      isAdmin
                        ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                        : "bg-[var(--color-bg-active)] text-[var(--color-text-secondary)]"
                    }`}
                  >
                    {isAdmin && <Crown size={11} />}
                    {isAdmin ? "管理员" : "成员"}
                  </span>
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-[var(--color-text-tertiary)]">
                  {user?.email && (
                    <span className="inline-flex items-center gap-1">
                      <Mail size={12} /> {user.email}
                    </span>
                  )}
                  {user?.email && joinDate && (
                    <span className="text-[var(--color-text-quaternary)]">·</span>
                  )}
                  {joinDate && (
                    <span className="inline-flex items-center gap-1">
                      <CalendarDays size={12} /> 加入于 {joinDate}
                    </span>
                  )}
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                {!showPwd && (
                  <button
                    type="button"
                    onClick={() => setShowPwd(true)}
                    className="btn btn-secondary btn-sm"
                  >
                    <KeyRound size={14} /> 修改密码
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => setLogoutConfirm(true)}
                  className="btn btn-sm border border-[var(--color-error-muted)] bg-transparent text-[var(--color-error)] hover:bg-[var(--color-error-subtle)]"
                >
                  <LogOut size={14} /> 退出登录
                </button>
              </div>
            </div>
            {/* 修改密码表单：行内展开（显隐切换 + 强度条 + 行内错误），替代原「账户安全」卡 */}
            {showPwd && (
              <div className="mt-4 space-y-3 border-t border-[var(--color-border-subtle)] pt-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div>
                    <label className={LABEL_CLS}>原密码</label>
                    <div className="relative">
                      <input
                        type={oldPwdVisible ? "text" : "password"}
                        value={oldPwd}
                        onChange={(e) => {
                          setOldPwd(e.target.value);
                          setPwdFormErr(null);
                        }}
                        className={`${INPUT_CLS} pr-9`}
                      />
                      <button
                        type="button"
                        onClick={() => setOldPwdVisible((v) => !v)}
                        aria-label={oldPwdVisible ? "隐藏原密码" : "显示原密码"}
                        className="absolute right-2 top-1/2 -translate-y-1/2 text-[var(--color-text-quaternary)] transition-colors hover:text-[var(--color-text-secondary)]"
                      >
                        {oldPwdVisible ? <EyeOff size={14} /> : <Eye size={14} />}
                      </button>
                    </div>
                  </div>
                  <div>
                    <label className={LABEL_CLS}>新密码（至少 6 位）</label>
                    <div className="relative">
                      <input
                        type={newPwdVisible ? "text" : "password"}
                        value={newPwd}
                        onChange={(e) => {
                          setNewPwd(e.target.value);
                          setPwdFormErr(null);
                        }}
                        className={`${INPUT_CLS} pr-9`}
                      />
                      <button
                        type="button"
                        onClick={() => setNewPwdVisible((v) => !v)}
                        aria-label={newPwdVisible ? "隐藏新密码" : "显示新密码"}
                        className="absolute right-2 top-1/2 -translate-y-1/2 text-[var(--color-text-quaternary)] transition-colors hover:text-[var(--color-text-secondary)]"
                      >
                        {newPwdVisible ? <EyeOff size={14} /> : <Eye size={14} />}
                      </button>
                    </div>
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <div className="flex flex-1 gap-1">
                    {([1, 2, 3] as const).map((seg) => (
                      <span
                        key={seg}
                        className={`h-1 flex-1 rounded-full transition-colors ${
                          strength.level >= seg ? STRENGTH_FILL[strength.level] : "bg-[var(--color-bg-active)]"
                        }`}
                      />
                    ))}
                  </div>
                  <span
                    className={`text-11 font-medium ${
                      strength.level >= 1 ? STRENGTH_TEXT[strength.level] : "text-[var(--color-text-quaternary)]"
                    }`}
                  >
                    {strength.label}
                  </span>
                </div>
                {pwdFormErr && (
                  <p className="flex items-center gap-1 text-xs text-[var(--color-error)]">
                    <AlertCircle size={12} /> {pwdFormErr}
                  </p>
                )}
                <div className="flex gap-2">
                  <button
                    onClick={handleChangePassword}
                    disabled={changingPwd}
                    className="btn btn-primary btn-sm"
                  >
                    {changingPwd ? (
                      <Loader2 size={14} className="animate-spin" />
                    ) : (
                      <KeyRound size={14} />
                    )}
                    确认修改
                  </button>
                  <button
                    onClick={() => {
                      setShowPwd(false);
                      setOldPwd("");
                      setNewPwd("");
                      setPwdFormErr(null);
                    }}
                    className="btn btn-ghost btn-sm"
                  >
                    取消
                  </button>
                </div>
              </div>
            )}
          </section>

          {/* 个人资料：头像（预设库/自定义上传/字符回退）+ 昵称/头像字符 + dirty 保存条；邮箱不可修改，只读展示于 Hero */}
          <Section>
                <SectionHeader icon={<User size={14} />} title="个人资料" />
                <div className="space-y-4">
                  {/* 头像：48px 预览（图片头像实时同步 Hero）+ 预设库 / 自定义上传 / 清除 */}
                  <div>
                    <label className={LABEL_CLS}>头像</label>
                    <div className="flex items-center gap-3">
                      <div className="flex h-12 w-12 shrink-0 items-center justify-center overflow-hidden rounded-full bg-[var(--color-accent-subtle)] text-sm font-semibold text-[var(--color-accent)]">
                        {hasImageAvatar ? (
                          <img src={avatar} alt="用户头像" className="h-full w-full object-cover" />
                        ) : (
                          avatarChar
                        )}
                      </div>
                      <div className="flex flex-wrap items-center gap-1.5">
                        <button
                          type="button"
                          className="btn btn-secondary btn-sm"
                          onClick={() => setLibraryOpen((o) => !o)}
                        >
                          <ImagePlus size={13} />
                          预设头像
                        </button>
                        <button
                          type="button"
                          className="btn btn-secondary btn-sm"
                          disabled={uploadingAvatar}
                          onClick={() => avatarFileRef.current?.click()}
                        >
                          <Upload size={13} />
                          {uploadingAvatar ? "上传中…" : "上传自定义"}
                        </button>
                        {hasImageAvatar && (
                          <Tooltip content="清除图片头像，恢复头像字符" variant="multiline" side="top">
                            <button
                              type="button"
                              className="btn btn-ghost btn-sm"
                              onClick={() => setAvatar("")}
                            >
                              <RefreshCw size={13} />
                              清除
                            </button>
                          </Tooltip>
                        )}
                      </div>
                      <span className="text-11 text-[var(--color-text-quaternary)]">
                        {avatarError
                          ? avatarError
                          : hasImageAvatar
                            ? avatar.startsWith("/avatars/user/")
                              ? "已选择预设头像"
                              : "已上传自定义头像"
                            : "未设置图片 · 显示头像字符"}
                      </span>
                    </div>
                    <input
                      ref={avatarFileRef}
                      type="file"
                      accept="image/png,image/jpeg,image/webp"
                      className="hidden"
                      onChange={(e) => {
                        const f = e.target.files?.[0];
                        e.target.value = ""; // 允许重复选择同一文件
                        if (f) void handleAvatarFile(f);
                      }}
                    />
                    {libraryOpen && (
                      <div className="mt-3 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-input)] p-3">
                        <div className="grid grid-cols-7 gap-1.5">
                          {USER_AVATAR_LIBRARY.map((item) => {
                            const url = userPresetAvatarUrl(item.file);
                            const selected = avatar === url;
                            return (
                              <Tooltip key={item.file} content={item.name} side="top">
                                <button
                                  type="button"
                                  onClick={() => {
                                    setAvatar(url);
                                    setLibraryOpen(false);
                                  }}
                                  className={`flex flex-col items-center gap-0.5 rounded-sm p-1 transition-colors hover:bg-[var(--color-bg-hover)] ${
                                    selected ? "bg-[var(--color-accent-subtle)]" : ""
                                  }`}
                                >
                                  <img
                                    src={url}
                                    alt={item.name}
                                    className="h-9 w-9 rounded-full object-cover"
                                  />
                                  <span className="w-full truncate text-center text-11 text-[var(--color-text-tertiary)]">
                                    {item.name}
                                  </span>
                                </button>
                              </Tooltip>
                            );
                          })}
                        </div>
                      </div>
                    )}
                  </div>
                  <div className="flex items-end gap-4">
                    <div className="min-w-0 flex-1">
                      <label className={LABEL_CLS}>昵称</label>
                      <input
                        value={nickname}
                        onChange={(e) => setNickname(e.target.value)}
                        placeholder="输入你的昵称"
                        className={INPUT_CLS}
                      />
                    </div>
                    <div>
                      <label className={LABEL_CLS}>头像字符（1-2 字符）</label>
                      <Tooltip
                        content="已使用图片头像，清除后可编辑字符"
                        variant="multiline"
                        side="top"
                        disabled={!hasImageAvatar}
                        wrapperClassName="block"
                      >
                        <input
                          value={hasImageAvatar ? "" : avatar}
                          maxLength={2}
                          disabled={hasImageAvatar}
                          onChange={(e) => setAvatar(e.target.value)}
                          placeholder={`${(nickname || user?.username || "A").slice(0, 2).toUpperCase()}`}
                          className={`${INPUT_CLS} w-20 text-center ${hasImageAvatar ? "opacity-50" : ""}`}
                        />
                      </Tooltip>
                    </div>
                  </div>
                </div>
                <div className="mt-4 flex items-center justify-end gap-3 border-t border-[var(--color-border-subtle)] pt-4">
                  {profileDirty && (
                    <span className="mr-auto inline-flex items-center gap-1.5 text-xs text-[var(--color-warning)]">
                      <span className="h-1.5 w-1.5 rounded-full bg-[var(--color-warning)]" />
                      有未保存的更改
                    </span>
                  )}
                  <button
                    onClick={handleSaveProfile}
                    disabled={saving}
                    className="btn btn-primary btn-sm"
                  >
                    {saving ? <Loader2 size={14} className="animate-spin" /> : <Save size={14} />}
                    保存资料
                  </button>
                </div>
          </Section>

          {/* 工作目录：只读回显当前设置 + 原生目录选择器（选中即保存），不支持手输路径 */}
          <Section>
                <SectionHeader icon={<FolderOpen size={14} />} title="工作目录" hint="自动保存" />
                <label className={LABEL_CLS}>默认打开的工作区路径</label>
                <div className="flex items-center gap-2">
                  <input
                    value={prefs.defaultWorkspace}
                    readOnly
                    placeholder="未设置 · 点击「浏览目录」选择"
                    className={`${INPUT_CLS} font-mono flex-1 truncate`}
                  />
                  <button
                    onClick={handlePickWorkspace}
                    className="btn btn-secondary btn-sm shrink-0"
                  >
                    <FolderOpen size={14} /> 浏览目录
                  </button>
                  {prefs.defaultWorkspace && (
                    <button
                      onClick={() => savePrefs({ defaultWorkspace: "" })}
                      aria-label="清除工作目录"
                      title="清除"
                      className="btn btn-ghost btn-sm shrink-0"
                    >
                      <X size={14} />
                    </button>
                  )}
                </div>
          </Section>

          {/* 对话排版：3 组分段选择 + 实时预览（预览直接消费 --chat-font-* 变量，与对话渲染同源） */}
          <Section>
                <SectionHeader icon={<Type size={14} />} title="对话排版" hint="即时生效" />
                <div className="space-y-3">
                  <Segmented
                    label="对话字号"
                    value={typography.fontSize}
                    onChange={(v) => updateTypography({ fontSize: v })}
                    options={[
                      { value: "sm", label: "紧凑" },
                      { value: "md", label: "标准" },
                      { value: "lg", label: "大" },
                    ]}
                  />
                  <Segmented
                    label="对话字体"
                    value={typography.fontFamily}
                    onChange={(v) => updateTypography({ fontFamily: v })}
                    options={[
                      { value: "sans", label: "无衬线" },
                      { value: "serif", label: "衬线" },
                    ]}
                  />
                  <Segmented
                    label="对话栏宽"
                    value={typography.width}
                    onChange={(v) => updateTypography({ width: v })}
                    options={[
                      { value: "standard", label: "标准" },
                      { value: "wide", label: "宽" },
                    ]}
                  />
                </div>
                <div className="mt-4 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-panel)] p-3">
                  <div className="mb-2 text-11 font-medium text-[var(--color-text-quaternary)]">预览</div>
                  <div
                    className="space-y-2"
                    style={{ fontFamily: "var(--chat-font-family)" }}
                  >
                    <div className="flex justify-end">
                      <span
                        className="max-w-[80%] rounded-md rounded-br-xs bg-[var(--color-accent-subtle)] px-2.5 py-1.5 text-[var(--color-text-primary)]"
                        style={{ fontSize: "var(--chat-font-size)" }}
                      >
                        帮我总结一下今天的会议要点
                      </span>
                    </div>
                    <p
                      className="leading-relaxed text-[var(--color-text-secondary)]"
                      style={{
                        fontSize: "var(--chat-font-size)",
                        maxWidth: typography.width === "wide" ? "88%" : "72%",
                      }}
                    >
                      好的，今天的会议围绕发布排期展开：周五冻结功能分支，下周二进行回归验证。
                    </p>
                  </div>
                </div>
          </Section>

          {/* 使用引导：行式（描述 + 右侧操作） */}
          <Section>
                <SectionHeader icon={<GraduationCap size={14} />} title="使用引导" />
                <div className="flex items-center justify-between gap-3">
                  <p className="min-w-0 text-xs leading-relaxed text-[var(--color-text-tertiary)]">
                    分步回顾对话、能力扩展、协作与设置等核心功能的用法。
                  </p>
                  <button
                    type="button"
                    onClick={() => {
                      if (user) {
                        useOnboardingStore.getState().openFor(user.id, "manual");
                      }
                    }}
                    disabled={!user}
                    className="btn btn-secondary btn-sm shrink-0"
                  >
                    重新打开引导
                  </button>
                </div>
          </Section>

          {/* 帮助文档：行式（描述 + 右侧操作），外链经系统浏览器打开 */}
          <Section>
                <SectionHeader icon={<LifeBuoy size={14} />} title="帮助文档" />
                <div className="flex items-center justify-between gap-3">
                  <p className="min-w-0 text-xs leading-relaxed text-[var(--color-text-tertiary)]">
                    访问在线帮助中心，查阅功能用法、常见问题与版本更新说明。
                  </p>
                  <button
                    type="button"
                    onClick={() => openExternal(HELP_DOC_URL)}
                    className="btn btn-secondary btn-sm shrink-0"
                  >
                    <ExternalLink size={14} /> 打开帮助中心
                  </button>
                </div>
          </Section>
        </div>
      </div>

      {/* 退出登录确认 */}
      <Modal
        isOpen={logoutConfirm}
        type="warning"
        title="退出登录"
        message="退出后需要重新输入账号密码才能进入工作台；未同步的本地偏好仍保留在本机。"
        confirmText="退出登录"
        isLoading={loggingOut}
        onClose={() => setLogoutConfirm(false)}
        onConfirm={() => {
          setLoggingOut(true);
          void logout()
            .catch((err) => {
              // 登出守卫 409（用户级数据隔离阶段四）：仍有会话运行被后端拒绝，
              // 保持登录态并提示先停止会话。
              addToast("error", "登出失败", apiErrorMessage(err));
            })
            .finally(() => setLoggingOut(false));
        }}
      />
    </div>
  );
}
