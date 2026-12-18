import { useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import {
  AlertCircle,
  ArrowRight,
  Briefcase,
  Building2,
  Check,
  CheckCircle2,
  Eye,
  EyeOff,
  Lock,
  Mail,
  Phone,
  User,
} from "lucide-react";
import { useAuthStore } from "../../store/authStore";
import { AuthInputField } from "./AuthInputField";
import { EASE_OUT } from "../../constants/motion";

export type AuthMode = "login" | "register";

/** 登录/注册错误清洗：剥掉历史 `[状态码] /v1/auth/...: ` 前缀，直接展示后端中文 message（方案 6.3.3）。 */
function cleanAuthMessage(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  return raw.replace(/^\[\d+\]\s*\/v1\/auth\/[\w/]+\s*:\s*/, "");
}

interface GlassCardProps {
  mode: AuthMode;
  setMode: (m: AuthMode) => void;
  /** 打开底部企业面板（卡片视图切换，非第三个分段 tab，方案 6.1）。 */
  onOpenEnterprise: () => void;
}

/* ── 右侧玻璃登录/注册卡 ── */
export const GlassCard: React.FC<GlassCardProps> = ({ mode, setMode, onOpenEnterprise }) => {
  const { login, register, enterpriseLogin, enterpriseRegister, authority } = useAuthStore();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [nickname, setNickname] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [showPw, setShowPw] = useState(false);
  // 忘记密码说明（UX 评审 P2-1）：本地账号无自助找回通道，点开即给明确出路。
  const [forgotHint, setForgotHint] = useState(false);
  const [remember, setRemember] = useState(true);
  // authority=square 时主表单直接切企业形态；「使用本地账号登录」小字链接切回本地形态（方案 5.6.7 / 6.3.1）。
  const [forceLocal, setForceLocal] = useState(false);
  const [account, setAccount] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [phone, setPhone] = useState("");
  const [dept, setDept] = useState("");
  const [position, setPosition] = useState("");

  const enterpriseForm = authority === "square" && !forceLocal;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    setNotice(null);
    // 企业形态（authority=square）：主表单提交走 enterprise 端点且不传 registry_url（后端从配置读，方案 6.3.2）。
    if (enterpriseForm) {
      if (mode === "login") {
        if (!account.trim() || !password) {
          setError("请输入账号和密码");
          return;
        }
        setLoading(true);
        try {
          await enterpriseLogin({ account: account.trim(), password, remember });
        } catch (err) {
          setError(cleanAuthMessage(err));
        } finally {
          setLoading(false);
        }
        return;
      }
      setLoading(true);
      try {
        const result = await enterpriseRegister({
          email,
          phone,
          password,
          name,
          dept: dept.trim() || undefined,
          position: position.trim() || undefined,
        });
        // 202 pending：不建立会话，停留在登录页等待管理员审批（方案 6.3.3）。
        if ("status" in result && result.status === "pending") {
          setNotice("注册申请已提交，请等待企业管理员审批");
        }
      } catch (err) {
        setError(cleanAuthMessage(err));
      } finally {
        setLoading(false);
      }
      return;
    }
    if (!username.trim() || !password) {
      setError("请输入用户名和密码");
      return;
    }
    setLoading(true);
    try {
      if (mode === "login") {
        await login(username.trim(), password, remember);
      } else {
        if (password.length < 8) {
          setError("密码至少 8 位");
          return;
        }
        await register(username.trim(), password, nickname.trim() || undefined);
      }
    } catch (err) {
      setError(cleanAuthMessage(err));
    } finally {
      setLoading(false);
    }
  };

  const switchMode = (target: AuthMode) => {
    setMode(target);
    setError(null);
    setNotice(null);
  };

  return (
    <motion.aside
      initial={{ opacity: 0, y: 24 }}
      animate={{ opacity: 1, y: 0 }}
      exit={{ opacity: 0, y: 24 }}
      transition={{ duration: 0.8, ease: EASE_OUT, delay: 0.2 }}
      className="relative order-1 overflow-hidden rounded-[var(--auth-radius-xl)] border p-8 sm:p-10 lg:order-2"
      style={{
        background: "var(--auth-glass-bg-strong)",
        borderColor: "var(--auth-glass-border)",
        boxShadow: "var(--auth-glass-shadow)",
      }}
    >
      {/* 顶部高光线 */}
      <div
        className="absolute inset-x-0 top-0 h-px"
        style={{
          background:
            "linear-gradient(90deg, transparent, rgba(255,255,255,0.9), transparent)",
        }}
      />
      {/* 右上角光晕 */}
      <div
        className="pointer-events-none absolute -right-[30%] -top-[50%] h-full w-[80%] rounded-full"
        style={{
          background:
            "radial-gradient(circle, rgba(0, 0, 0, 0.05), transparent 60%)",
        }}
      />

      {/* 卡片头部：模式切换（ava 保留注册入口） */}
      <div className="relative mb-5">
        <div className="mb-4 flex rounded-lg p-1" style={{ background: "var(--auth-input-bg)" }}>
          {(["login", "register"] as const).map((m) => (
            <button
              key={m}
              type="button"
              /* 修复：此前两个 tab 共用翻转函数，点击当前已激活 tab 会误切到另一模式
                 （UX 报告 P1-1 注册表单未见密码即源于此）。改为按点击目标直接设模式。 */
              onClick={() => switchMode(m)}
              className={`flex-1 rounded-md py-2 text-13 font-semibold transition-all ${
                mode === m ? "text-white shadow-sm" : ""
              }`}
              style={
                mode === m
                  ? { background: "var(--auth-accent-gradient)" }
                  : { color: "var(--auth-ink-mute)" }
              }
            >
              {m === "login" ? "登录" : "注册"}
            </button>
          ))}
        </div>
        <div
          className="mb-1.5 text-13 italic"
          style={{
            fontFamily: "var(--font-serif)",
            color: "var(--auth-accent)",
          }}
        >
          {mode === "login" ? "Welcome back" : "Let's begin"}
        </div>
        <h2
          className="text-28 font-medium tracking-tight sm:text-30"
          style={{
            fontFamily: "var(--font-serif)",
            color: "var(--auth-ink)",
            marginBottom: "6px",
          }}
        >
          {mode === "login" ? "登录你的工作空间" : "创建你的工作空间"}
        </h2>
        <p className="text-13" style={{ color: "var(--auth-ink-mute)" }}>
          {mode === "login"
            ? enterpriseForm
              ? "使用企业账号（手机号或邮箱）登录，开启今日工作。"
              : "使用账号密码登录，开启今日工作。"
            : enterpriseForm
              ? "填写企业身份信息，加入你的企业工作空间。"
              : "内测阶段免费创建，一键拥有专属数字分身。"}
        </p>
      </div>

      {/* 表单 */}
      <form onSubmit={handleSubmit} noValidate>
        <AnimatePresence mode="wait">
          {error && (
            <motion.div
              key="err"
              initial={{ opacity: 0, y: -6 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -6 }}
              className="mb-3.5 flex items-center gap-2.5 rounded-[var(--auth-radius)] border px-3.5 py-2.5 text-xs"
              style={{
                background: "var(--auth-rose-tint)",
                borderColor: "rgba(244, 63, 94, 0.25)",
                color: "var(--auth-rose)",
              }}
            >
              <AlertCircle size={14} className="shrink-0" />
              <span>{error}</span>
            </motion.div>
          )}
          {!error && notice && (
            <motion.div
              key="notice"
              initial={{ opacity: 0, y: -6 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -6 }}
              className="mb-3.5 flex items-center gap-2.5 rounded-[var(--auth-radius)] border px-3.5 py-2.5 text-xs"
              style={{
                background: "var(--auth-emerald-tint)",
                borderColor: "rgba(5, 150, 105, 0.25)",
                color: "var(--auth-emerald)",
              }}
            >
              <CheckCircle2 size={14} className="shrink-0" />
              <span>{notice}</span>
            </motion.div>
          )}
        </AnimatePresence>

        {/* 用户名（仅本地形态；企业形态改为「账号」= 手机号或邮箱） */}
        {!enterpriseForm && (
        <div className="mb-3.5">
          <label
            className="mb-1.5 flex items-center justify-between text-xs font-medium"
            style={{ color: "var(--auth-ink-soft)" }}
          >
            <span>{mode === "register" ? "用户名" : "用户名 / 工作邮箱"}</span>
          </label>
          <div className="relative">
            {mode === "register" ? (
              <User
                size={16}
                className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--auth-ink-mute)" }}
              />
            ) : (
              <Mail
                size={16}
                className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--auth-ink-mute)" }}
              />
            )}
            <input
              type="text"
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              placeholder={mode === "register" ? "3-32 位字母/数字/下划线" : "you@company.com"}
              autoComplete="username"
              required
              className="w-full rounded-[var(--auth-radius)] border py-3 pl-[42px] pr-3.5 text-sm outline-none transition-all"
              style={{
                background: "var(--auth-input-bg)",
                borderColor: "var(--auth-input-border)",
                color: "var(--auth-ink)",
              }}
              onFocus={(e) => {
                e.currentTarget.style.background = "var(--auth-input-bg-focus)";
                e.currentTarget.style.borderColor = "var(--auth-input-border-focus)";
                e.currentTarget.style.boxShadow = "0 0 0 4px var(--auth-input-ring)";
              }}
              onBlur={(e) => {
                e.currentTarget.style.background = "var(--auth-input-bg)";
                e.currentTarget.style.borderColor = "var(--auth-input-border)";
                e.currentTarget.style.boxShadow = "none";
              }}
            />
          </div>
        </div>
        )}

        {/* 昵称（仅注册 + 本地形态） */}
        <AnimatePresence>
          {mode === "register" && !enterpriseForm && (
            <motion.div
              key="nick"
              initial={{ opacity: 0, height: 0, marginBottom: 0 }}
              animate={{ opacity: 1, height: "auto", marginBottom: 14 }}
              exit={{ opacity: 0, height: 0, marginBottom: 0 }}
              transition={{ duration: 0.25 }}
              className="overflow-hidden"
            >
              <label
                className="mb-1.5 flex items-center justify-between text-xs font-medium"
                style={{ color: "var(--auth-ink-soft)" }}
              >
                <span>昵称（可选）</span>
              </label>
              <input
                type="text"
                value={nickname}
                onChange={(e) => setNickname(e.target.value)}
                placeholder="如何称呼您"
                className="w-full rounded-[var(--auth-radius)] border px-3.5 py-3 text-sm outline-none transition-all"
                style={{
                  background: "var(--auth-input-bg)",
                  borderColor: "var(--auth-input-border)",
                  color: "var(--auth-ink)",
                }}
                onFocus={(e) => {
                  e.currentTarget.style.background = "var(--auth-input-bg-focus)";
                  e.currentTarget.style.borderColor = "var(--auth-input-border-focus)";
                  e.currentTarget.style.boxShadow = "0 0 0 4px var(--auth-input-ring)";
                }}
                onBlur={(e) => {
                  e.currentTarget.style.background = "var(--auth-input-bg)";
                  e.currentTarget.style.borderColor = "var(--auth-input-border)";
                  e.currentTarget.style.boxShadow = "none";
                }}
              />
            </motion.div>
          )}
        </AnimatePresence>

        {/* 密码（本地形态，带忘记密码提示；企业形态用下方 AuthInputField） */}
        {!enterpriseForm && (
        <div className="mb-3.5">
          <label
            className="mb-1.5 flex items-center justify-between text-xs font-medium"
            style={{ color: "var(--auth-ink-soft)" }}
          >
            <span>密码</span>
            {mode === "login" ? (
              <button
                type="button"
                onClick={() => setForgotHint((v) => !v)}
                className="text-11 font-medium hover:underline"
                style={{ color: "var(--auth-accent)" }}
              >
                忘记密码？
              </button>
            ) : (
              /* 注册态密码策略说明（UX 评审 P2-1）：不是可点链接，直接成为提示。 */
              <span className="text-11 font-normal" style={{ color: "var(--auth-ink-mute)" }}>
                至少 8 位，建议字母 + 数字
              </span>
            )}
          </label>
          {/* 忘记密码出路（UX 评审 P2-1）：本地账号无邮箱找回，说明重置路径。 */}
          {mode === "login" && forgotHint ? (
            <div
              className="mb-1.5 rounded-[var(--auth-radius)] border px-3 py-2 text-11 leading-relaxed"
              style={{
                background: "var(--auth-glass-bg)",
                borderColor: "var(--auth-glass-border)",
                color: "var(--auth-ink-soft)",
              }}
            >
              本地账号不支持自助找回密码：请联系管理员在服务端重置后重新登录；企业账号请联系企业管理员。
            </div>
          ) : null}
          <div className="relative">
            <Lock
              size={16}
              className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2"
              style={{ color: "var(--auth-ink-mute)" }}
            />
            <input
              type={showPw ? "text" : "password"}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              placeholder={mode === "register" ? "至少 8 位，建议字母+数字" : "••••••••"}
              autoComplete={mode === "login" ? "current-password" : "new-password"}
              required
              className="w-full rounded-[var(--auth-radius)] border py-3 pl-[42px] pr-10 text-sm outline-none transition-all"
              style={{
                background: "var(--auth-input-bg)",
                borderColor: "var(--auth-input-border)",
                color: "var(--auth-ink)",
              }}
              onFocus={(e) => {
                e.currentTarget.style.background = "var(--auth-input-bg-focus)";
                e.currentTarget.style.borderColor = "var(--auth-input-border-focus)";
                e.currentTarget.style.boxShadow = "0 0 0 4px var(--auth-input-ring)";
              }}
              onBlur={(e) => {
                e.currentTarget.style.background = "var(--auth-input-bg)";
                e.currentTarget.style.borderColor = "var(--auth-input-border)";
                e.currentTarget.style.boxShadow = "none";
              }}
            />
            <button
              type="button"
              onClick={() => setShowPw((s) => !s)}
              aria-label={showPw ? "隐藏密码" : "显示密码"}
              className="absolute right-3 top-1/2 -translate-y-1/2 rounded p-1 transition-colors"
              style={{ color: "var(--auth-ink-mute)" }}
            >
              {showPw ? <EyeOff size={16} /> : <Eye size={16} />}
            </button>
          </div>
        </div>
        )}

        {/* 企业形态（authority=square 且未切回本地）：登录=账号(手机号或邮箱)+密码；注册=姓名/邮箱/手机号/密码/部门/岗位 */}
        {enterpriseForm && mode === "login" && (
          <>
            <AuthInputField
              label="账号"
              value={account}
              onChange={setAccount}
              placeholder="手机号或邮箱"
              icon={User}
              autoComplete="username"
              required
            />
            <AuthInputField
              label="密码"
              type="password"
              value={password}
              onChange={setPassword}
              placeholder="••••••••"
              autoComplete="current-password"
              required
            />
          </>
        )}
        {enterpriseForm && mode === "register" && (
          <>
            <AuthInputField
              label="姓名"
              value={name}
              onChange={setName}
              placeholder="真实姓名"
              icon={User}
              required
            />
            <AuthInputField
              label="邮箱"
              value={email}
              onChange={setEmail}
              placeholder="you@company.com"
              icon={Mail}
              autoComplete="email"
              required
            />
            <AuthInputField
              label="手机号"
              value={phone}
              onChange={setPhone}
              placeholder="11 位手机号"
              icon={Phone}
              autoComplete="tel"
              required
            />
            <AuthInputField
              label="密码"
              type="password"
              value={password}
              onChange={setPassword}
              placeholder="至少 8 位，建议字母+数字"
              autoComplete="new-password"
              required
            />
            <AuthInputField
              label="部门（可选）"
              value={dept}
              onChange={setDept}
              placeholder="如：研发部"
              icon={Building2}
            />
            <AuthInputField
              label="岗位（可选）"
              value={position}
              onChange={setPosition}
              placeholder="如：工程师"
              icon={Briefcase}
            />
          </>
        )}

        {/* 记住登录（仅登录） */}
        <AnimatePresence>
          {mode === "login" && (
            <motion.div
              key="remember"
              initial={{ opacity: 0, height: 0 }}
              animate={{ opacity: 1, height: "auto" }}
              exit={{ opacity: 0, height: 0 }}
              transition={{ duration: 0.25 }}
              className="overflow-hidden mb-[18px]"
            >
              <div className="flex items-center justify-between text-xs">
                <label className="flex cursor-pointer select-none items-center gap-2">
                  <input
                    type="checkbox"
                    checked={remember}
                    onChange={(e) => setRemember(e.target.checked)}
                    className="sr-only"
                  />
                  <span
                    className="grid h-4 w-4 place-items-center rounded-xs transition-all"
                    style={{
                      background: remember ? "var(--auth-accent)" : "transparent",
                      borderColor: remember
                        ? "var(--auth-accent)"
                        : "var(--auth-ink-faint)",
                      borderWidth: "1.5px",
                      borderStyle: "solid",
                    }}
                  >
                    {remember && <Check size={10} className="text-white" />}
                  </span>
                  <span style={{ color: "var(--auth-ink-soft)" }}>保持登录</span>
                </label>
                <span style={{ color: "var(--auth-ink-mute)", fontSize: "11px" }}>
                  {enterpriseForm ? "企业会话与广场策略保持一致" : "90 天免重新认证"}
                </span>
              </div>
            </motion.div>
          )}
        </AnimatePresence>

        {/* 提交按钮 */}
        <button
          type="submit"
          disabled={loading}
          className="relative flex w-full items-center justify-center gap-2 overflow-hidden rounded-[var(--auth-radius)] py-3.5 text-sm font-semibold transition-all hover:-translate-y-0.5 disabled:cursor-not-allowed disabled:opacity-60"
          style={{
            background: "var(--auth-btn-gradient)",
            color: "var(--color-text-inverse)",
            boxShadow: "var(--auth-btn-gradient-shadow)",
          }}
          onMouseEnter={(e) => {
            if (!loading) {
              e.currentTarget.style.boxShadow =
                "var(--auth-btn-gradient-shadow-hover)";
            }
          }}
          onMouseLeave={(e) => {
            e.currentTarget.style.boxShadow = "var(--auth-btn-gradient-shadow)";
          }}
        >
          {loading ? (
            <span className="h-4 w-4 animate-spin rounded-full border-2 border-white/30 border-t-white" />
          ) : (
            <>
              <span>{mode === "login" ? "进入工作空间" : "创建并进入工作空间"}</span>
              <ArrowRight size={16} />
            </>
          )}
        </button>

        {/* 注册入口权重（UX 报告 P2-4）：登录态在提交按钮下方补一条明确的注册文案入口，
            不只依赖顶部分段 tab，降低新用户发现注册路径的成本。 */}
        {mode === "login" && !enterpriseForm && (
          <p
            className="mt-3 text-center text-12"
            style={{ color: "var(--auth-ink-mute)" }}
          >
            还没有账号？
            <button
              type="button"
              onClick={() => switchMode("register")}
              className="ml-1 font-semibold hover:underline"
              style={{ color: "var(--auth-accent)" }}
            >
              免费创建工作空间
            </button>
          </p>
        )}
      </form>

      {/* 企业入口（信任栏下方独立链接，方案 6.1）：local → 打开企业面板；square → 本地/企业形态切换 + 更换广场地址 */}
      <div className="mt-4 flex items-center justify-center gap-3">
        {authority === "square" ? (
          <>
            <button
              type="button"
              onClick={() => {
                setForceLocal((v) => !v);
                setError(null);
                setNotice(null);
              }}
              className="text-11 font-medium hover:underline"
              style={{ color: "var(--auth-accent)" }}
            >
              {forceLocal ? "使用企业账号登录" : "使用本地账号登录"}
            </button>
            <span className="text-11" style={{ color: "var(--auth-ink-faint)" }}>
              ·
            </span>
            <button
              type="button"
              onClick={onOpenEnterprise}
              className="text-11 font-medium hover:underline"
              style={{ color: "var(--auth-accent)" }}
            >
              更换企业广场地址
            </button>
          </>
        ) : (
          <button
            type="button"
            onClick={onOpenEnterprise}
            className="inline-flex items-center gap-1.5 text-13 font-medium hover:underline"
            style={{ color: "var(--auth-accent)" }}
          >
            <Building2 size={14} />
            使用企业版账号登录
          </button>
        )}
      </div>
    </motion.aside>
  );
};
