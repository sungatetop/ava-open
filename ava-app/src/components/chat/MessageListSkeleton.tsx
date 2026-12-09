/**
 * 会话历史首屏加载骨架：复用消息流实际布局尺寸（头像 var(--message-avatar-size)、
 * 名称行、内容行高 ≈ --chat-font-size × 1.6），animate-shimmer 扫光表达加载中。
 * 仅用于「历史拉取中且无任何消息」场景，替代原纯文本占位（对标 dsh loadingHistory）。
 * reduced-motion 下 shimmer 由 index.css 全局降级为静止底色块。
 */
export function MessageListSkeleton() {
  return (
    <div className="space-y-[var(--msg-turn-gap)] py-2" aria-hidden="true">
      {/* 回合 1：用户右对齐短气泡 → Agent 头像 + 名称 + 三行回答 */}
      <div className="flex flex-row-reverse gap-3">
        <div
          className="shrink-0 rounded-full bg-[var(--color-bg-active)]"
          style={{ width: "var(--message-avatar-size)", height: "var(--message-avatar-size)" }}
        />
        <div className="animate-shimmer h-9 w-[38%] rounded-xl" />
      </div>
      <div className="flex gap-3">
        <div
          className="shrink-0 rounded-full bg-[var(--color-bg-active)]"
          style={{ width: "var(--message-avatar-size)", height: "var(--message-avatar-size)" }}
        />
        <div className="min-w-0 flex-1">
          <div className="mb-1.5 h-3 w-14 rounded-sm animate-shimmer" />
          <div className="space-y-2">
            <div className="h-[23px] w-[92%] rounded-sm animate-shimmer" />
            <div className="h-[23px] w-[78%] rounded-sm animate-shimmer" />
            <div className="h-[23px] w-[55%] rounded-sm animate-shimmer" />
          </div>
        </div>
      </div>
      {/* 回合 2：用户气泡 → Agent 回答（两行，渐收暗示内容将接续） */}
      <div className="flex flex-row-reverse gap-3">
        <div
          className="shrink-0 rounded-full bg-[var(--color-bg-active)]"
          style={{ width: "var(--message-avatar-size)", height: "var(--message-avatar-size)" }}
        />
        <div className="animate-shimmer h-9 w-[52%] rounded-xl" />
      </div>
      <div className="flex gap-3">
        <div
          className="shrink-0 rounded-full bg-[var(--color-bg-active)]"
          style={{ width: "var(--message-avatar-size)", height: "var(--message-avatar-size)" }}
        />
        <div className="min-w-0 flex-1">
          <div className="mb-1.5 h-3 w-14 rounded-sm animate-shimmer" />
          <div className="space-y-2">
            <div className="h-[23px] w-[86%] rounded-sm animate-shimmer" />
            <div className="h-[23px] w-[64%] rounded-sm animate-shimmer" />
          </div>
        </div>
      </div>
    </div>
  );
}
