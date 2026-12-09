import { useCallback, useEffect, useRef, useState } from "react";
import { FileCode, ListTodo, NotebookPen, Palette, Settings2 } from "lucide-react";
import { welcomeApi } from "../../api/welcome";
import type { WelcomeData } from "../../types/welcome";
import { MAIN_AGENT_AVATAR } from "../../constants/agentAvatars";
import { useModelCatalogStore } from "../../store/modelCatalogStore";
import { useAppViewStore } from "../../store/appViewStore";

interface WelcomeMessageProps {
  agentName?: string;
  /** 点击建议/卡片：`workspacePath` 为卡片归属工作空间（缺省 = 沿用当前工作空间）。 */
  onSuggestionClick: (text: string, workspacePath?: string | null) => void;
}

/** 卡片图标（按索引循环；对话区保持中性：图标统一灰阶，不做彩色化）。 */
const CARD_ICONS = [ListTodo, FileCode, NotebookPen, Palette];

/** 静态降级建议（后端不可用/无数据时使用，与 server 端 defaults 同文案）。 */
const SUGGESTIONS: { text: string; icon: React.ReactNode }[] = [
  { text: "帮我规划一个项目", icon: <ListTodo size={14} /> },
  { text: "解释这段代码", icon: <FileCode size={14} /> },
  { text: "总结当前工作进展", icon: <NotebookPen size={14} /> },
  { text: "生成一个创作画布", icon: <Palette size={14} /> },
];

/** 后台生成中的重拉延迟（给 LLM 留出完成时间）。 */
const REFRESH_RETRY_DELAY_MS = 5000;

export function WelcomeMessage({ agentName = "Ava", onSuggestionClick }: WelcomeMessageProps) {
  const [data, setData] = useState<WelcomeData | null>(null);
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState(false);
  const retryTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const retried = useRef(false);
  // 模型目录（UX 评审 P1-1）：首屏即可判定「模型未配置」，不必等到发送被拦截。
  const catalogStatus = useModelCatalogStore((s) => s.status);
  const catalogModels = useModelCatalogStore((s) => s.models);
  const catalogDefault = useModelCatalogStore((s) => s.defaultModel);

  useEffect(() => {
    void useModelCatalogStore.getState().ensured();
  }, []);

  const chatModels = catalogModels.filter((m) => m.kind === "chat" && m.enabled);
  const needsModelConfig =
    catalogStatus === "ready" &&
    (chatModels.length === 0 || !chatModels.some((m) => m.id === catalogDefault));

  const fetchWelcome = useCallback(async () => {
    try {
      const resp = await welcomeApi.get();
      const welcome = resp.welcome;
      const hasData = Boolean(welcome?.greeting) && Array.isArray(welcome?.actions) && welcome.actions.length > 0;
      if (hasData) {
        setData(welcome);
        setFailed(false);
      } else {
        setFailed(true);
      }
      // 后台生成中：仅单次延迟重拉，拿不到即下次进入生效。
      if (resp.refreshing && !retried.current) {
        retried.current = true;
        retryTimer.current = setTimeout(() => {
          retryTimer.current = null;
          void fetchWelcome();
        }, REFRESH_RETRY_DELAY_MS);
      }
    } catch {
      setFailed(true);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void fetchWelcome();
    return () => {
      if (retryTimer.current !== null) {
        clearTimeout(retryTimer.current);
        retryTimer.current = null;
      }
    };
  }, [fetchWelcome]);

  const header = (
    <div className="flex flex-col items-center gap-3">
      <div className="flex items-center gap-3">
        <img
          src={MAIN_AGENT_AVATAR}
          alt={agentName}
          className="w-11 h-11 rounded-xl object-cover border border-[var(--color-border-subtle)]"
        />
        <div>
          <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">{agentName}</h2>
          <p className="text-12 text-[var(--color-text-tertiary)]">您的数字分身</p>
        </div>
      </div>
      {/* 模型未配置引导条（UX 评审 P1-1）：把「发不出去」的事前拦截变成首屏
          可见的一步指导，点击直达模型引擎页。 */}
      {needsModelConfig ? (
        <div className="flex items-center gap-2 rounded-md border border-[var(--color-warning)] px-3 py-2 text-12">
          <span className="text-[var(--color-text-secondary)]">
            尚未配置可用的对话模型，发送前需先完成配置
          </span>
          <button
            type="button"
            onClick={() => useAppViewStore.getState().openSettingsTab("model")}
            className="flex shrink-0 items-center gap-1 font-semibold text-[var(--color-accent)] hover:underline"
          >
            <Settings2 size={12} />
            前往设置
          </button>
        </div>
      ) : null}
    </div>
  );

  // 加载中：骨架屏。
  if (loading && !data && !failed) {
    return (
      <div className="flex flex-col items-center justify-center py-20 space-y-6">
        {header}
        <div className="h-6 w-80 max-w-full bg-[var(--color-bg-hover)] rounded-md animate-pulse" />
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 w-full max-w-[800px]">
          {[1, 2, 3, 4].map((i) => (
            <div
              key={i}
              className="h-[76px] bg-[var(--color-bg-hover)] border border-[var(--color-border-default)] rounded-md animate-pulse"
            />
          ))}
        </div>
      </div>
    );
  }

  // 降级：请求失败或数据为空 → 静态建议（保持现有单列 UI）。
  if (failed || !data) {
    return (
      <div className="flex flex-col items-center justify-center py-20 space-y-6">
        {header}
        <p className="text-sm text-[var(--color-text-secondary)] max-w-md text-center">
          您好，我是 {agentName}。我可以帮您完成各种任务，从规划到执行。
        </p>
        <div className="grid gap-2 w-full max-w-md">
          {SUGGESTIONS.map((s) => (
            <button
              key={s.text}
              onClick={() => onSuggestionClick(s.text)}
              className="flex items-center gap-2.5 text-left px-4 py-3 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] text-13 text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] transition-colors"
            >
              <span className="shrink-0 text-[var(--color-text-tertiary)]">{s.icon}</span>
              {s.text}
            </button>
          ))}
        </div>
      </div>
    );
  }

  // 个性化数据：问候语（长度自适应字号）+ 2 列快捷卡片。
  return (
    <div className="flex flex-col items-center justify-center py-20 space-y-6 w-full max-w-[800px] mx-auto px-4">
      {header}
      <h2
        className={`font-semibold text-[var(--color-text-primary)] text-center leading-snug ${
          data.greeting.length > 25 ? "text-20" : "text-24"
        }`}
      >
        {data.greeting}
      </h2>
      <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 w-full">
        {data.actions.map((action, idx) => {
          const Icon = CARD_ICONS[idx % CARD_ICONS.length];
          return (
            <button
              key={`${action.title}-${idx}`}
              onClick={() => onSuggestionClick(action.prompt, action.workspace_path)}
              className="group flex items-start gap-3 text-left p-4 rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] hover:bg-[var(--color-bg-hover)] transition-colors"
            >
              <span className="shrink-0 w-8 h-8 rounded-sm bg-[var(--color-bg-hover)] group-hover:bg-[var(--color-bg-panel)] border border-[var(--color-border-subtle)] flex items-center justify-center text-[var(--color-text-tertiary)] group-hover:text-[var(--color-text-primary)] transition-colors">
                <Icon size={15} />
              </span>
              <span className="min-w-0 flex-1">
                <span className="block text-13 font-medium text-[var(--color-text-primary)] group-hover:text-[var(--color-accent)] transition-colors">
                  {action.title}
                </span>
                <span className="block text-12 text-[var(--color-text-secondary)] leading-relaxed line-clamp-2 mt-1">
                  {action.prompt}
                </span>
              </span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
