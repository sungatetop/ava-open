/**
 * 管家徽标（悬浮球 / 标题条共用的品牌形象位）。
 *
 * 未选择形象时渲染默认的品牌服务铃（accent 渐变底 + on-accent 铃形符号）；
 * 用户在设置页「管家形象」选定后，统一替换为对应的管家角色头像
 * （来源：public/brand/butlers/，经 butlerAvatarStore 持久化）。
 */

import { resolveAvatar, useButlerAvatarStore } from "../../store/butlerAvatarStore";

interface ButlerAvatarProps {
  /** 容器尺寸类（默认徽标的圆形底 / 头像的裁剪框）。 */
  className?: string;
  /** 默认铃形符号的尺寸类。 */
  iconClassName?: string;
  /** 强制渲染默认服务铃（设置页「默认形象」预览用，不跟随当前选择）。 */
  forceDefault?: boolean;
}

export function ButlerAvatar({
  className = "",
  iconClassName = "size-3 text-white",
  forceDefault = false,
}: ButlerAvatarProps) {
  const avatarId = useButlerAvatarStore((s) => s.avatarId);
  const avatar = forceDefault ? null : resolveAvatar(avatarId);

  if (avatar) {
    return (
      <img
        src={avatar.src}
        alt={avatar.label}
        aria-hidden
        draggable={false}
        className={`shrink-0 rounded-full object-cover ${className}`}
      />
    );
  }

  return (
    <span
      className={`flex shrink-0 items-center justify-center rounded-full ${className}`}
      style={{ background: "var(--color-accent-gradient)" }}
    >
      <svg viewBox="0 0 24 24" fill="none" aria-hidden className={iconClassName}>
        {/* 服务铃：顶钮 + 铃罩 + 底座 + 铃舌 */}
        <circle cx="12" cy="3.4" r="1.5" fill="currentColor" />
        <path d="M12 6a7.2 7.2 0 0 1 7.2 7.2V16H4.8v-2.8A7.2 7.2 0 0 1 12 6Z" fill="currentColor" />
        <rect x="3.4" y="17.4" width="17.2" height="1.9" rx="0.95" fill="currentColor" />
        <circle cx="12" cy="20.9" r="1.4" fill="currentColor" />
      </svg>
    </span>
  );
}
