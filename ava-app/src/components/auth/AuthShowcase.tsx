import { useEffect, useRef, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { BookOpen, Network, Shield, Workflow } from "lucide-react";
import { EASE_OUT } from "../../constants/motion";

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

/* ── 能力轮播 ── */
export const Showcase: React.FC = () => {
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
            className="h-1.5 rounded-full transition-[width,background-color] duration-[var(--duration-slow)]"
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
