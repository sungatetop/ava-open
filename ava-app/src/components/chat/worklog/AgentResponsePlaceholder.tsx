import { useEffect, useState } from "react";
import { Search, MessageCircleQuestion, Lightbulb, Sparkles } from "lucide-react";

const placeholderSteps = [
  { icon: Search, text: "搜索思路，先把问题拆开" },
  { icon: MessageCircleQuestion, text: "澄清需求边界，避免答偏" },
  { icon: Lightbulb, text: "在那之前要多想" },
  { icon: Sparkles, text: "整理可执行的下一步" },
];

interface AgentResponsePlaceholderProps {
  agentName?: string;
}

/** 响应开始前的占位提示：展示智能体"正在思考"的过渡状态。
 *  仅在加载早期、尚未出现任何可见内容（工具/正文/思考）时显示。 */
export function AgentResponsePlaceholder({ agentName = "Ava" }: AgentResponsePlaceholderProps) {
  const [stepIndex, setStepIndex] = useState(() => Math.floor(Math.random() * placeholderSteps.length));
  const current = placeholderSteps[stepIndex % placeholderSteps.length];
  const Icon = current.icon;

  useEffect(() => {
    const timer = window.setInterval(() => {
      setStepIndex((value) => value + 1);
    }, 2200);
    return () => window.clearInterval(timer);
  }, []);

  return (
    <div className="w-full">
      <div className="flex w-full items-center gap-2 rounded-md px-1.5 py-0.5 text-left text-[length:var(--wl-step-size)] leading-6 text-[var(--color-text-secondary)] theme-transition">
        <span className="relative shrink-0 opacity-80">
          <Icon size={12} />
          <span className="absolute -right-0.5 -top-0.5 h-1.5 w-1.5 rounded-full bg-[var(--color-accent)] opacity-70 animate-ping" />
        </span>
        <span className="min-w-0 flex-1 truncate">
          {agentName} 正在思考：{current.text}
        </span>
        <span className="flex shrink-0 gap-1 pr-1" aria-hidden="true">
          <span className="h-1 w-1 rounded-full bg-[var(--color-text-tertiary)] animate-bounce [animation-delay:-0.2s]" />
          <span className="h-1 w-1 rounded-full bg-[var(--color-text-tertiary)] animate-bounce [animation-delay:-0.1s]" />
          <span className="h-1 w-1 rounded-full bg-[var(--color-text-tertiary)] animate-bounce" />
        </span>
      </div>
    </div>
  );
}
