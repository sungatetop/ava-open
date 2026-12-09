/**
 * 管家形象设置：选择管家悬浮球与徽标使用的角色形象。
 *
 * 选项 = 默认品牌服务铃 + `public/brand/butlers/` 内置管家角色库
 * （Ava 管家形象选型素材，256px 预压缩）；选择经 butlerAvatarStore
 * 持久化，悬浮球 / 浮窗 / 管家视图标题条实时跟随。
 */

import { Check } from "lucide-react";

import { ButlerAvatar } from "../../butler/ButlerAvatar";
import {
  BUTLER_AVATARS,
  useButlerAvatarStore,
} from "../../../store/butlerAvatarStore";
import { Tooltip } from "../../common/Tooltip";

export function ButlerAvatarSettings() {
  const avatarId = useButlerAvatarStore((s) => s.avatarId);
  const setAvatarId = useButlerAvatarStore((s) => s.setAvatarId);

  return (
    <div className="h-full flex flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">管家形象</h2>
        <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
          选择管家悬浮球与徽标的角色形象，设置后立即生效并跨窗口同步。
        </p>
      </div>

      <div className="flex-1 overflow-y-auto p-6 custom-scrollbar">
        <div className="mx-auto max-w-4xl space-y-5">
          {/* 默认形象卡片 */}
          <section className="surface-panel surface-border-default rounded-lg p-5">
            <h3 className="text-14 font-semibold text-[var(--color-text-primary)]">默认形象</h3>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              品牌服务铃（Ava 渐变底），未选择角色时使用。
            </p>
            <div className="mt-4">
              <AvatarOption
                key="default"
                selected={avatarId === null}
                preview={
                  <ButlerAvatar
                    className="size-16"
                    iconClassName="size-7 text-[var(--color-text-on-accent)]"
                    forceDefault
                  />
                }
                label="服务铃（默认）"
                onSelect={() => setAvatarId(null)}
              />
            </div>
          </section>

          {/* 管家角色库 */}
          <section className="surface-panel surface-border-default rounded-lg p-5">
            <h3 className="text-14 font-semibold text-[var(--color-text-primary)]">管家角色库</h3>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              内置 {BUTLER_AVATARS.length} 位管家角色，点击即设为悬浮球形象。
            </p>
            <div className="mt-4 grid grid-cols-4 gap-3 sm:grid-cols-5 lg:grid-cols-6">
              {BUTLER_AVATARS.map((avatar) => (
                <AvatarOption
                  key={avatar.id}
                  selected={avatarId === avatar.id}
                  preview={
                    /* 选项预览直接渲染该形象头像（ButlerAvatar 是「当前选择」驱动，不适用逐项展示） */
                    <img
                      src={avatar.src}
                      alt={avatar.label}
                      aria-hidden
                      draggable={false}
                      className="size-16 shrink-0 rounded-full object-cover"
                    />
                  }
                  label={avatar.label}
                  onSelect={() => setAvatarId(avatar.id)}
                />
              ))}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}

/** 单个形象选项：圆形预览 + 选中角标 + 名称。 */
function AvatarOption({
  selected,
  preview,
  label,
  onSelect,
}: {
  selected: boolean;
  preview: React.ReactNode;
  label: string;
  onSelect: () => void;
}) {
  return (
    <Tooltip content={label} side="top">
      <button
        type="button"
        onClick={onSelect}
        aria-pressed={selected}
        className={`group relative flex w-full flex-col items-center gap-2 rounded-lg border p-3 transition-colors ${
          selected
            ? "border-[var(--color-accent)] bg-[var(--color-bg-active)]"
            : "border-[var(--color-border-subtle)] hover:border-[var(--color-border-strong)] hover:bg-[var(--color-bg-hover)]"
        }`}
      >
        {preview}
        {selected ? (
          <span className="absolute right-2 top-2 flex size-4 items-center justify-center rounded-full bg-[var(--color-accent)] text-white">
            <Check size={10} strokeWidth={3} />
          </span>
        ) : null}
        <span className="w-full truncate text-center text-11 text-[var(--color-text-secondary)]">
          {label}
        </span>
      </button>
    </Tooltip>
  );
}
