import { motion } from "framer-motion";
import { EASE_OUT } from "../../constants/motion";
import { Showcase } from "./AuthShowcase";

/* ── 左侧叙事 ── */
export const Narrative: React.FC = () => (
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
