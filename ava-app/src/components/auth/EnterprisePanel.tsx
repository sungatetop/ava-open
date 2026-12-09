import React, { useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import {
  AlertCircle,
  ArrowLeft,
  ArrowRight,
  Briefcase,
  Building2,
  CheckCircle2,
  Loader2,
  Mail,
  Phone,
  Server,
  User,
} from "lucide-react";
import { enterpriseApi } from "../../api/enterprise";
import { useAuthStore } from "../../store/authStore";
import type { EnterpriseServerInfo } from "../../types/enterprise";
import { AuthInputField } from "./AuthInputField";
import { EASE_OUT } from "../../constants/motion";

/* ============================================================
 * 企业面板：登录卡片底部「使用企业版账号登录」独立入口（方案 6.1 / 6.3.4）。
 * 流程：输入企业广场地址 → 连接（探测 server-info）→ 注册 / 登录（携带用户输入地址）。
 * 会话模型与本地登录完全一致（setSessionToken + user），不新增 store。
 * ============================================================ */

type PanelMode = "login" | "register";
type ProbeState = "idle" | "probing" | "ok" | "error";

interface EnterprisePanelProps {
  /** 返回主卡片（authority=local 回本地表单；authority=square 回企业形态主表单）。 */
  onBack: () => void;
}

/** 沿用登录页既有错误清洗：剥掉可能的历史 `[状态码] /v1/auth/...: ` 前缀（方案 6.3.3）。 */
function cleanEnterpriseError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  return raw.replace(/^\[\d+\]\s*\/v1\/auth\/[\w/]+\s*:\s*/, "");
}

/** 登录页企业面板：地址探测 + 企业注册/登录表单。 */
export function EnterprisePanel({ onBack }: EnterprisePanelProps) {
  const authority = useAuthStore((s) => s.authority);
  const enterpriseLogin = useAuthStore((s) => s.enterpriseLogin);
  const enterpriseRegister = useAuthStore((s) => s.enterpriseRegister);

  const [address, setAddress] = useState("");
  const [probe, setProbe] = useState<ProbeState>("idle");
  const [serverInfo, setServerInfo] = useState<EnterpriseServerInfo | null>(null);
  const [panelMode, setPanelMode] = useState<PanelMode>("login");
  const [account, setAccount] = useState("");
  const [password, setPassword] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [phone, setPhone] = useState("");
  const [dept, setDept] = useState("");
  const [position, setPosition] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const connected = probe === "ok" && serverInfo !== null;
  const registrationClosed = connected && !serverInfo.registration.open;

  const handleConnect = async () => {
    setError(null);
    setNotice(null);
    const trimmed = address.trim();
    if (!trimmed) {
      setError("请输入企业广场地址");
      return;
    }
    setProbe("probing");
    try {
      const info = await enterpriseApi.probeServer(trimmed);
      setServerInfo(info);
      setProbe("ok");
      // 未开放注册时仅保留登录入口（后端注册接口同样会 403 兜底）。
      if (!info.registration.open) setPanelMode("login");
    } catch (err) {
      setServerInfo(null);
      setProbe("error");
      setError(cleanEnterpriseError(err));
    }
  };

  const switchPanelMode = (m: PanelMode) => {
    setPanelMode(m);
    setError(null);
    setNotice(null);
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    setNotice(null);
    const registryUrl = address.trim();
    if (panelMode === "login") {
      if (!account.trim() || !password) {
        setError("请输入手机号/邮箱和密码");
        return;
      }
      setLoading(true);
      try {
        await enterpriseLogin({ registry_url: registryUrl, account: account.trim(), password });
      } catch (err) {
        setError(cleanEnterpriseError(err));
      } finally {
        setLoading(false);
      }
      return;
    }
    setLoading(true);
    try {
      const result = await enterpriseRegister({
        registry_url: registryUrl,
        email,
        phone,
        password,
        name,
        dept: dept.trim() || undefined,
        position: position.trim() || undefined,
      });
      if ("status" in result && result.status === "pending") {
        // 202 待审批：不进入工作空间，停留在登录页（方案 6.3.3）。
        setNotice("注册申请已提交，请等待企业管理员审批");
      }
    } catch (err) {
      setError(cleanEnterpriseError(err));
    } finally {
      setLoading(false);
    }
  };

  return (
    <motion.aside
      initial={{ opacity: 0, y: 24 }}
      animate={{ opacity: 1, y: 0 }}
      exit={{ opacity: 0, y: 24 }}
      transition={{ duration: 0.5, ease: EASE_OUT }}
      className="relative overflow-hidden rounded-[var(--auth-radius-xl)] border p-8 sm:p-10"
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

      {/* 返回主卡片 */}
      <button
        type="button"
        onClick={onBack}
        className="mb-5 inline-flex items-center gap-1.5 text-11 font-medium transition-colors hover:underline"
        style={{ color: "var(--auth-ink-mute)" }}
      >
        <ArrowLeft size={12} />
        {authority === "square" ? "返回登录" : "返回本地登录"}
      </button>

      {/* 卡片头部：登录/注册分段（沿用主卡样式；未开放注册时禁用注册段） */}
      <div className="relative mb-7">
        <div className="mb-4 flex rounded-lg p-1" style={{ background: "var(--auth-input-bg)" }}>
          {(["login", "register"] as const).map((m) => {
            const disabled = m === "register" && registrationClosed;
            return (
              <button
                key={m}
                type="button"
                disabled={disabled}
                onClick={() => switchPanelMode(m)}
                className={`flex-1 rounded-md py-2 text-13 font-semibold transition-all disabled:cursor-not-allowed disabled:opacity-50 ${
                  panelMode === m ? "text-white shadow-sm" : ""
                }`}
                style={
                  panelMode === m
                    ? { background: "var(--auth-accent-gradient)" }
                    : { color: "var(--auth-ink-mute)" }
                }
              >
                {m === "login" ? "登录" : "注册"}
              </button>
            );
          })}
        </div>
        <div
          className="mb-1.5 text-13 italic"
          style={{
            fontFamily: "var(--font-serif)",
            color: "var(--auth-accent)",
          }}
        >
          Enterprise
        </div>
        <h2
          className="text-28 font-medium tracking-tight sm:text-30"
          style={{
            fontFamily: "var(--font-serif)",
            color: "var(--auth-ink)",
            marginBottom: "6px",
          }}
        >
          使用企业版账号
        </h2>
        <p className="text-13" style={{ color: "var(--auth-ink-mute)" }}>
          连接你的企业广场，以企业身份进入工作空间。
        </p>
      </div>

      <form onSubmit={handleSubmit} noValidate>
        {/* 企业广场地址 + 连接 */}
        <div className="mb-3.5">
          <label
            className="mb-1.5 flex items-center justify-between text-xs font-medium"
            style={{ color: "var(--auth-ink-soft)" }}
          >
            <span>企业广场地址</span>
          </label>
          <div className="flex gap-2">
            <div className="relative flex-1">
              <Building2
                size={16}
                className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--auth-ink-mute)" }}
              />
              <input
                type="text"
                value={address}
                onChange={(e) => setAddress(e.target.value)}
                placeholder="https://square.acme.com"
                autoComplete="url"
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
            <button
              type="button"
              onClick={handleConnect}
              disabled={probe === "probing"}
              className="inline-flex shrink-0 items-center gap-1.5 rounded-[var(--auth-radius)] px-4 text-sm font-semibold transition-all hover:-translate-y-0.5 disabled:cursor-not-allowed disabled:opacity-60"
              style={{
                background: "var(--auth-accent-gradient)",
                color: "var(--color-text-inverse)",
                boxShadow: "var(--auth-btn-gradient-shadow)",
              }}
            >
              {probe === "probing" ? (
                <Loader2 size={15} className="animate-spin" />
              ) : (
                <Server size={15} />
              )}
              连接
            </button>
          </div>
        </div>

        {/* 探测结果：企业名 + 注册策略 */}
        {connected && serverInfo && (
          <motion.div
            initial={{ opacity: 0, y: -6 }}
            animate={{ opacity: 1, y: 0 }}
            className="mb-3.5 flex items-center gap-2.5 rounded-[var(--auth-radius)] border px-3.5 py-2.5 text-xs"
            style={{
              background: "var(--auth-emerald-tint)",
              borderColor: "rgba(5, 150, 105, 0.25)",
              color: "var(--auth-emerald)",
            }}
          >
            <CheckCircle2 size={14} className="shrink-0" />
            <span>
              {serverInfo.server_name} ·{" "}
              {registrationClosed
                ? "未开放注册"
                : serverInfo.registration.auto_approve
                  ? "注册即用"
                  : "需管理员审批"}
            </span>
          </motion.div>
        )}

        {/* 提示/错误横幅 */}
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

        {connected ? (
          <>
            {/* 企业登录：单输入框（手机号或邮箱）+ 密码 */}
            {panelMode === "login" ? (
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
            ) : (
              <>
                {/* 企业注册：姓名/邮箱/手机号必填，部门/岗位可选（phone 缺失或非法前端即时报错不发请求） */}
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

            {/* 提交按钮 */}
            <button
              type="submit"
              disabled={loading}
              className="relative mt-1 flex w-full items-center justify-center gap-2 overflow-hidden rounded-[var(--auth-radius)] py-3.5 text-sm font-semibold transition-all hover:-translate-y-0.5 disabled:cursor-not-allowed disabled:opacity-60"
              style={{
                background: "var(--auth-btn-gradient)",
                color: "var(--color-text-inverse)",
                boxShadow: "var(--auth-btn-gradient-shadow)",
              }}
              onMouseEnter={(e) => {
                if (!loading) {
                  e.currentTarget.style.boxShadow = "var(--auth-btn-gradient-shadow-hover)";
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
                  <span>{panelMode === "login" ? "进入工作空间" : "创建并进入工作空间"}</span>
                  <ArrowRight size={16} />
                </>
              )}
            </button>
          </>
        ) : (
          <p className="py-2 text-xs" style={{ color: "var(--auth-ink-mute)" }}>
            输入企业管理员分发的广场地址并连接，即可注册或登录。
          </p>
        )}
      </form>

      {/* 信任栏（与主卡一致，保持视觉延续） */}
      <div className="mt-6 pt-5" style={{ borderTop: "1px solid rgba(0,0,0,0.06)" }}>
        <div
          className="text-center text-11 font-semibold tracking-wide"
          style={{ color: "var(--auth-ink-mute)" }}
        >
          企业级安全 · 账号由企业广场统一管理
        </div>
      </div>
    </motion.aside>
  );
}
