import React, { useEffect, useRef, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import {
  AlertCircle,
  ArrowRight,
  BookOpen,
  Briefcase,
  Building2,
  Check,
  CheckCircle2,
  Eye,
  EyeOff,
  Lock,
  Mail,
  Network,
  Phone,
  Shield,
  Sparkles,
  User,
  Workflow,
} from "lucide-react";
import { useAuthStore } from "../../store/authStore";
import { useToastStore } from "../../store/toastStore";
import { Modal } from "../common/Modal";
import { AuthInputField } from "./AuthInputField";
import { EnterprisePanel } from "./EnterprisePanel";
import { EASE_OUT } from "../../constants/motion";

/* ============================================================
 * Ava · Glass Studio Login
 * 基于方案 B：精致玻璃态浅色风格，面向办公与知识工作者
 * 设计令牌见 design-tokens.css 中 --auth-* 前缀变量
 * 兼容 ava 的 API 契约：支持 登录/注册 双模式、remember 参数、错误通过 throw 抛出
 * ============================================================ */

type AuthMode = "login" | "register";

/** 登录/注册错误清洗：剥掉历史 `[状态码] /v1/auth/...: ` 前缀，直接展示后端中文 message（方案 6.3.3）。 */
function cleanAuthMessage(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  return raw.replace(/^\[\d+\]\s*\/v1\/auth\/[\w/]+\s*:\s*/, "");
}

// ── 能力轮播数据 ──
interface Capability {
  icon: React.ComponentType<{ size?: number; className?: string }>;
  title: string;
  desc: string;
  tag: string;
}

const CAPABILITIES: Capability[] = [
  {
    icon: BookOpen,
    title: "上下文记忆",
    desc: "跨会话保留项目脉络、决策与偏好，无需重复交代背景。",
    tag: "Knowledge Graph",
  },
  {
    icon: Network,
    title: "多 Agent 协作",
    desc: "编排专家智能体团队，分工处理研究、写作、数据分析与执行。",
    tag: "Agent Orchestration",
  },
  {
    icon: Shield,
    title: "本地优先",
    desc: "数据存储于本机，端到端加密同步，敏感项目可不触网运行。",
    tag: "Privacy by Design",
  },
  {
    icon: Workflow,
    title: "自动化工作流",
    desc: "定时任务、事件触发、跨应用联动，让重复工作自动完成。",
    tag: "Workflow Automation",
  },
];

/* ── 背景层：渐变网格 + 浮动 blob ── */
const MeshBackground: React.FC = () => {
  return (
    <div className="pointer-events-none absolute inset-0 overflow-hidden">
      {/* 渐变网格底色 */}
      <div
        className="absolute inset-0"
        style={{
          background: `
            radial-gradient(ellipse 50% 40% at 15% 20%, var(--auth-mesh-1), transparent 60%),
            radial-gradient(ellipse 45% 35% at 85% 15%, var(--auth-mesh-2), transparent 60%),
            radial-gradient(ellipse 40% 30% at 75% 85%, var(--auth-mesh-3), transparent 60%),
            radial-gradient(ellipse 50% 40% at 20% 80%, var(--auth-mesh-4), transparent 60%),
            var(--auth-bg)
          `,
          filter: "saturate(1.05)",
        }}
      />
      {/* 浮动 blob */}
      <motion.div
        className="absolute rounded-full"
        style={{
          width: 320,
          height: 320,
          top: "10%",
          left: "5%",
          background: "var(--auth-mesh-1)",
          filter: "blur(60px)",
          opacity: 0.5,
        }}
        animate={{ x: [0, 40, 0], y: [0, -30, 0], scale: [1, 1.08, 1] }}
        transition={{ duration: 14, repeat: Infinity, ease: "easeInOut" }}
      />
      <motion.div
        className="absolute rounded-full"
        style={{
          width: 280,
          height: 280,
          top: "60%",
          right: "8%",
          background: "var(--auth-mesh-2)",
          filter: "blur(60px)",
          opacity: 0.5,
        }}
        animate={{ x: [0, -30, 0], y: [0, 40, 0], scale: [1, 1.1, 1] }}
        transition={{ duration: 16, repeat: Infinity, ease: "easeInOut", delay: -4 }}
      />
      <motion.div
        className="absolute rounded-full"
        style={{
          width: 240,
          height: 240,
          bottom: "5%",
          left: "40%",
          background: "var(--auth-mesh-4)",
          filter: "blur(60px)",
          opacity: 0.45,
        }}
        animate={{ x: [0, 30, 0], y: [0, -20, 0], scale: [1, 1.12, 1] }}
        transition={{ duration: 18, repeat: Infinity, ease: "easeInOut", delay: -8 }}
      />
    </div>
  );
};

/* ── 顶部品牌栏 ── */
/** 团队试用联系邮箱（申请试用弹窗展示）。 */
const TRIAL_CONTACT_EMAIL = "scaling_agent@126.com";

const TopBar: React.FC = () => {
  const { addToast } = useToastStore();
  const [trialOpen, setTrialOpen] = useState(false);

  const copyEmail = () => {
    navigator.clipboard.writeText(TRIAL_CONTACT_EMAIL).then(() => {
      addToast("success", "已复制", `联系邮箱 ${TRIAL_CONTACT_EMAIL} 已复制到剪贴板`);
    });
  };

  return (
    <header className="relative z-10 flex items-center justify-between px-6 py-5 sm:px-12">
      <motion.div
        initial={{ opacity: 0, y: -8 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.6, ease: EASE_OUT }}
        className="flex items-center gap-3"
      >
        <div
          className="grid h-9 w-9 place-items-center rounded-md"
          style={{
            background: "var(--auth-accent-gradient)",
            boxShadow: "0 8px 20px -6px rgba(0, 0, 0, 0.35)",
          }}
        >
          <div className="relative z-10">
            <Sparkles size={18} className="text-white" />
          </div>
        </div>
        <div
          className="text-22 font-medium tracking-tight"
          style={{ fontFamily: "var(--font-serif)", color: "var(--auth-ink)" }}
        >
          Ava{" "}
          <em
            className="italic font-normal"
            style={{ color: "var(--auth-accent)" }}
          >
            Studio
          </em>
        </div>
      </motion.div>

      <motion.div
        initial={{ opacity: 0, y: -8 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.6, ease: EASE_OUT, delay: 0.1 }}
        className="flex items-center gap-2"
      >
        <button
          type="button"
          onClick={() => setTrialOpen(true)}
          className="inline-flex items-center gap-1.5 rounded-full px-3.5 py-2 text-xs font-medium transition-all hover:-translate-y-0.5"
          style={{
            background: "var(--auth-ink)",
            color: "var(--auth-bg)",
          }}
        >
          申请团队试用
        </button>
      </motion.div>

      {/* 申请团队试用弹窗：展示联系邮箱 */}
      <Modal
        isOpen={trialOpen}
        onClose={() => setTrialOpen(false)}
        title="申请团队试用"
        size="sm"
      >
        <div className="space-y-4">
          <p className="text-14 leading-relaxed text-[var(--color-text-secondary)]">
            团队版支持多人协作、统一管理与专属配额，并支持 Ava Square 私有化部署。如需开通团队试用，请通过邮件与我们联系，并附上团队名称、规模与使用场景。
          </p>
          <div className="flex items-center justify-between gap-3 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-input)] px-3.5 py-2.5">
            <span className="min-w-0 truncate text-14 font-medium text-[var(--color-text-primary)]">
              {TRIAL_CONTACT_EMAIL}
            </span>
            <button
              type="button"
              onClick={copyEmail}
              className="shrink-0 rounded-sm px-3 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] transition-colors"
            >
              复制邮箱
            </button>
          </div>
        </div>
      </Modal>
    </header>
  );
};

/* ── 能力轮播 ── */
const Showcase: React.FC = () => {
  const [idx, setIdx] = useState(0);
  const timerRef = useRef<ReturnType<typeof setInterval> | null>(null);

  const start = () => {
    stop();
    timerRef.current = setInterval(() => {
      setIdx((i) => (i + 1) % CAPABILITIES.length);
    }, 4500);
  };
  const stop = () => {
    if (timerRef.current) {
      clearInterval(timerRef.current);
      timerRef.current = null;
    }
  };

  useEffect(() => {
    start();
    return stop;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div
      className="relative max-w-[460px] overflow-hidden rounded-[var(--auth-radius-lg)] border"
      style={{
        background: "var(--auth-glass-bg)",
        borderColor: "var(--auth-glass-border)",
        boxShadow: "var(--auth-glass-shadow)",
      }}
    >
      <div className="relative">
        <AnimatePresence mode="wait">
          <motion.div
            key={idx}
            initial={{ opacity: 0, x: 24 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: -24 }}
            transition={{ duration: 0.5, ease: EASE_OUT }}
            className="flex items-start gap-4 p-6"
          >
            <div
              className="grid h-11 w-11 shrink-0 place-items-center rounded-md"
              style={{
                background: "var(--auth-accent-tint)",
                color: "var(--auth-accent)",
              }}
            >
              {(() => {
                const Icon = CAPABILITIES[idx].icon;
                return <Icon size={22} />;
              })()}
            </div>
            <div className="min-w-0 flex-1">
              <h4
                className="mb-1 text-18 font-medium"
                style={{
                  fontFamily: "var(--font-serif)",
                  color: "var(--auth-ink)",
                }}
              >
                {CAPABILITIES[idx].title}
              </h4>
              <p
                className="text-13 leading-relaxed"
                style={{ color: "var(--auth-ink-soft)" }}
              >
                {CAPABILITIES[idx].desc}
              </p>
              <span
                className="mt-2 inline-block text-11 font-semibold tracking-wide"
                style={{ color: "var(--auth-accent)" }}
              >
                {CAPABILITIES[idx].tag}
              </span>
            </div>
          </motion.div>
        </AnimatePresence>
      </div>

      {/* 指示点 */}
      <div className="absolute bottom-3.5 right-4 flex gap-1.5">
        {CAPABILITIES.map((_, i) => (
          <button
            key={i}
            type="button"
            onClick={() => setIdx(i)}
            aria-label={`切换到第 ${i + 1} 项`}
            className="h-1.5 rounded-full transition-all duration-300"
            style={{
              width: i === idx ? 18 : 6,
              background:
                i === idx ? "var(--auth-accent)" : "var(--auth-ink-faint)",
            }}
          />
        ))}
      </div>
    </div>
  );
};

/* ── 左侧叙事 ── */
const Narrative: React.FC = () => (
  // 单列布局（<lg，如 960×640 桌面窗口）：登录卡 order-1 前置保证首屏可达
  // （UX 报告 P0-1）；lg 双列时叙事区回到左列。
  <section className="order-2 flex flex-col justify-center py-6 lg:order-1">
    <motion.div
      initial={{ opacity: 0, y: 16 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.7, ease: EASE_OUT }}
      className="mb-7 inline-flex items-center gap-2.5 self-start rounded-full border px-3.5 py-1.5"
      style={{
        background: "var(--auth-glass-bg)",
        borderColor: "var(--auth-glass-border)",
      }}
    >
      <span
        className="h-1.5 w-1.5 rounded-full"
        style={{
          background: "var(--auth-emerald)",
          boxShadow: "0 0 0 3px var(--auth-emerald-tint)",
        }}
      />
      <span
        className="text-11 font-semibold tracking-wide"
        style={{ color: "var(--auth-accent)" }}
      >
        面向办公与创作的桌面智能体
      </span>
    </motion.div>

    <motion.h1
      initial={{ opacity: 0, y: 20 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.8, ease: EASE_OUT, delay: 0.1 }}
      className="text-44 font-normal leading-[1.02] tracking-tight sm:text-56 lg:text-64"
      style={{
        fontFamily: "var(--font-serif)",
        color: "var(--auth-ink)",
        marginBottom: "24px",
      }}
    >
      让 Ava 成为
      <br />
      你的
      <span
        style={{
          color: "var(--auth-accent)",
        }}
      >
        分身
      </span>
    </motion.h1>

    <motion.p
      initial={{ opacity: 0, y: 20 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.8, ease: EASE_OUT, delay: 0.2 }}
      className="mb-9 max-w-[460px] text-15 leading-relaxed sm:text-16"
      style={{ color: "var(--auth-ink-soft)" }}
    >
      Ava 把对话、文档、知识库、自动化与多 Agent 协作融合在同一桌面空间。
      像与一位资深同事共事：理解上下文，主动协作，尊重你的工作流。
    </motion.p>

    <motion.div
      initial={{ opacity: 0, y: 20 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.8, ease: EASE_OUT, delay: 0.3 }}
    >
      <Showcase />
    </motion.div>
  </section>
);

interface GlassCardProps {
  mode: AuthMode;
  setMode: (m: AuthMode) => void;
  /** 打开底部企业面板（卡片视图切换，非第三个分段 tab，方案 6.1）。 */
  onOpenEnterprise: () => void;
}

/* ── 右侧玻璃登录/注册卡 ── */
const GlassCard: React.FC<GlassCardProps> = ({ mode, setMode, onOpenEnterprise }) => {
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

/* ── 主组件 ── */
/** 登录 / 注册页（Glass Studio 风格）。 */
export function AuthPage() {
  const [mode, setMode] = useState<AuthMode>("login");
  // 卡片视图：local = 本地/企业形态主表单；enterprise = 底部企业面板（独立链接入口，非第三个分段 tab）。
  const [view, setView] = useState<"local" | "enterprise">("local");

  return (
    <div
      className="relative min-h-0 flex-1 overflow-y-auto"
      style={{ background: "var(--auth-bg)" }}
    >
      <MeshBackground />

      <div className="relative z-10 flex min-h-full flex-col">
        <TopBar />

        {/* min-h-fit：低视口下列表内容高于剩余空间时，main 不再被 flex 收缩
            压到可视区高度（否则卡片内容溢出被裁切且外层无滚动条，UX 报告 N-4）。 */}
        <main className="mx-auto grid min-h-fit w-full max-w-[1240px] flex-1 grid-cols-1 gap-8 px-6 py-4 sm:px-12 lg:grid-cols-[1fr_480px] lg:gap-16 lg:px-12">
          <Narrative />
          <AnimatePresence mode="wait">
            {view === "enterprise" ? (
              <EnterprisePanel key="enterprise" onBack={() => setView("local")} />
            ) : (
              <GlassCard
                key="local"
                mode={mode}
                setMode={setMode}
                onOpenEnterprise={() => setView("enterprise")}
              />
            )}
          </AnimatePresence>
        </main>

        <footer
          className="relative z-10 flex flex-wrap items-center justify-between gap-3 px-6 py-5 text-11 sm:px-12"
          style={{ color: "var(--auth-ink-mute)" }}
        >
          <span>© 2026 Ava Systems · 为办公与创作而生</span>
          <div className="flex gap-4">
            <span>服务条款</span>
            <span>隐私政策</span>
            <span>v1.0.0</span>
          </div>
        </footer>
      </div>
    </div>
  );
}
