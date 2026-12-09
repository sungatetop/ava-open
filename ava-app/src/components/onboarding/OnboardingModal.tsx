import { useEffect, useRef } from "react";
import {
  Blocks,
  MessageSquare,
  Settings2,
  Users,
  type LucideIcon,
} from "lucide-react";
import { Modal } from "../common/Modal";
import { useAuthStore } from "../../store/authStore";
import { useOnboardingStore } from "../../store/onboardingStore";
import { useAppViewStore } from "../../store/appViewStore";
import { resolveChatModelGuard } from "../../store/modelCatalogStore";
import { useToastStore } from "../../store/toastStore";

interface OnboardingStep {
  title: string;
  icon: LucideIcon;
  /** 步骤要点：仅介绍当前已上线的核心能力，不承诺未实现入口。 */
  points: string[];
}

const STEPS: OnboardingStep[] = [
  {
    title: "从一次对话开始",
    icon: MessageSquare,
    points: [
      "在对话中直接下达任务，Ava 会规划并逐步执行",
      "支持拖入或附加文件，作为任务的上下文",
      "左侧边栏可切换智能体、查看会话历史",
    ],
  },
  {
    title: "发现并扩展能力",
    icon: Blocks,
    points: [
      "智能体广场：按职业与任务挑选专家智能体",
      "插件中心：统一管理技能、插件与 MCP 连接",
      "安装后回到对话即可直接使用",
    ],
  },
  {
    title: "编排、协作与任务",
    icon: Users,
    points: [
      "编排：把多步骤流程固化为可复用的工作流",
      "智能体团队与同事群聊：多个智能体协作完成任务",
      "任务：查看定时任务与后台运行状态",
    ],
  },
  {
    title: "记录、配置与个性化",
    icon: Settings2,
    points: [
      "轨迹：回看每一步执行过程与授权记录",
      "设置 → 模型引擎：配置供应商、密钥与默认模型",
      "设置 → 权限与安全：决定哪些操作需要确认",
    ],
  },
];

/**
 * 首次使用分步引导：复用通用 Modal 的焦点陷阱与 dialog 语义，
 * 覆盖登录后自动弹出与设置页手动重进两条路径（同一实例）。
 */
export function OnboardingModal() {
  const user = useAuthStore((s) => s.user);
  const open = useOnboardingStore((s) => s.open);
  const step = useOnboardingStore((s) => s.step);
  const ownerId = useOnboardingStore((s) => s.ownerId);
  const next = useOnboardingStore((s) => s.next);
  const prev = useOnboardingStore((s) => s.prev);
  const close = useOnboardingStore((s) => s.close);
  const complete = useOnboardingStore((s) => s.complete);
  const skip = useOnboardingStore((s) => s.skip);
  const headingRef = useRef<HTMLHeadingElement>(null);

  // 步骤切换后将焦点移至标题，键盘与读屏用户可感知当前所处步骤。
  useEffect(() => {
    if (open) headingRef.current?.focus();
  }, [step, open]);

  // 仅对当前登录账号渲染；登出或切号后旧实例自动失效。
  if (!open || !user || user.id !== ownerId) return null;

  /** 完成引导的闭环校验（UX 报告 P1-4）：未配置可用对话模型时不静默关闭，
   *  直接落到模型设置页并给出可见提示，避免「开始使用」后首条消息才暴露失败。 */
  const finish = async () => {
    complete();
    const guard = await resolveChatModelGuard();
    if (!guard) return;
    useAppViewStore.getState().openSettingsTab("model");
    useToastStore.getState().addToast("info", "还差一步：配置对话模型", guard);
  };

  const stepMeta = STEPS[step];
  const isLast = step === STEPS.length - 1;
  const StepIcon = stepMeta.icon;

  return (
    <Modal
      isOpen={open}
      onClose={close}
      title="欢迎使用 Ava"
      size="lg"
      hideFooter
      closeOnBackdrop={false}
    >
      <div className="flex flex-col gap-4">
        <div className="flex items-center gap-2" aria-hidden="true">
          {STEPS.map((s, i) => (
            <span
              key={s.title}
              className={`h-1.5 flex-1 rounded-full transition-colors ${
                i <= step
                  ? "bg-[var(--color-accent)]"
                  : "bg-[var(--color-bg-active)]"
              }`}
            />
          ))}
        </div>
        <p className="sr-only" aria-live="polite">
          {`第 ${step + 1} 步，共 ${STEPS.length} 步：${stepMeta.title}`}
        </p>
        <div className="flex items-center gap-3">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
            <StepIcon size={18} />
          </div>
          <h4
            ref={headingRef}
            tabIndex={-1}
            className="text-16 font-semibold text-[var(--color-text-primary)] outline-none"
          >
            {stepMeta.title}
          </h4>
        </div>
        <ul className="space-y-2">
          {stepMeta.points.map((point) => (
            <li
              key={point}
              className="flex items-start gap-2 text-sm leading-relaxed text-[var(--color-text-secondary)]"
            >
              <span
                className="mt-[7px] h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--color-text-tertiary)]"
                aria-hidden="true"
              />
              {point}
            </li>
          ))}
        </ul>
        <div className="flex items-center justify-between border-t border-[var(--color-border-subtle)] pt-4">
          <button
            type="button"
            onClick={skip}
            className="rounded-md px-3 py-1.5 text-sm font-medium text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            跳过引导
          </button>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={prev}
              disabled={step === 0}
              className="rounded-md border border-[var(--color-border-default)] px-4 py-2 text-sm font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:cursor-not-allowed disabled:opacity-50"
            >
              上一步
            </button>
            {isLast ? (
              /* 末步直达动作（UX 评审 P1-1）：完成引导并打开模型引擎页，
                 把「去配置模型」从纯文字提示变成一步可达。 */
              <button
                type="button"
                onClick={() => {
                  complete();
                  useAppViewStore.getState().openSettingsTab("model");
                }}
                className="rounded-md border border-[var(--color-border-default)] px-4 py-2 text-sm font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]"
              >
                立即配置模型
              </button>
            ) : null}
            <button
              type="button"
              onClick={isLast ? () => void finish() : next}
              className="rounded-md bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)]"
            >
              {isLast ? "开始使用" : "下一步"}
            </button>
          </div>
        </div>
      </div>
    </Modal>
  );
}
