/**
 * React 启动态 Splash：与 index.html 的静态首绘同视觉，接管后展示真实启动阶段。
 * 仅呈现可证实状态（如认证恢复中），不伪造进度百分比或“服务已就绪”。
 */
import { MAIN_AGENT_AVATAR } from "../../constants/agentAvatars";

export function StartupSplash({ status }: { status: string }) {
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-5 bg-[var(--color-bg-app)] px-6 text-center">
      <img
        src={MAIN_AGENT_AVATAR}
        alt=""
        className="size-14 rounded-lg"
      />
      <div className="text-lg font-semibold tracking-tight text-[var(--color-text-primary)]">
        Ava
      </div>
      <p
        className="text-13 text-[var(--color-text-tertiary)]"
        aria-live="polite"
      >
        {status}
      </p>
      <div
        className="h-[3px] w-40 overflow-hidden rounded-full bg-[var(--color-bg-active)]"
        role="progressbar"
        aria-label="Ava 启动中"
      >
        <div className="splash-indeterminate h-full w-1/2 rounded-full bg-[var(--color-accent)]" />
      </div>
    </div>
  );
}
