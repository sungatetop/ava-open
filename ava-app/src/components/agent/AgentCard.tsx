import { Trash2 } from "lucide-react";
import type { AgentDef } from "../../types/agent";
import { Tooltip } from "../common/Tooltip";
import { AgentAvatar, avatarUrl } from "./AgentAvatar";

/** 智能体卡片：
 *  - 「使用」按钮随卡片悬停淡入，位于名称右侧；
 *  - 「删除」为 icon 按钮，位于卡片右上角随悬停淡入（仅非内置）；
 *  - 卡片主体点击进入详情，底部 meta 展示技能数与来源。
 *  :hover + :focus-within 双触发保证键盘可达性。 */
export function AgentCard({
  agent,
  onUse,
  onDetail,
  onDelete,
}: {
  agent: AgentDef;
  onUse: () => void;
  onDetail: () => void;
  onDelete: () => void;
}) {
  const isBuiltin = agent.source === "builtin";
  return (
    // 卡片主体 = 详情入口（div onClick + 键盘可达），内部操作按钮 stopPropagation
    <div
      role="button"
      tabIndex={0}
      onClick={onDetail}
      onKeyDown={(e) => {
        if (e.key === "Enter" && e.target === e.currentTarget) onDetail();
      }}
      className="group relative flex cursor-pointer flex-col rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-panel)] p-4 transition-colors hover:bg-[var(--color-bg-hover)]"
    >
      {/* ④ 删除 icon：右上角，悬停淡入 + 红色反馈 */}
      {!isBuiltin && (
        <Tooltip content="删除智能体" side="top" wrapperClassName="absolute right-3 top-3">
          <button
            onClick={(e) => {
              e.stopPropagation();
              onDelete();
            }}
            aria-label="删除智能体"
            className="flex h-7 w-7 items-center justify-center rounded-sm text-[var(--color-text-tertiary)] opacity-0 transition-[opacity,color,background-color] duration-[var(--duration-micro)] ease-[var(--ease-out)] hover:bg-[var(--color-error-subtle)] hover:text-[var(--color-error)] focus-visible:opacity-100 group-hover:opacity-100 group-focus-within:opacity-100"
          >
            <Trash2 size={13} />
          </button>
        </Tooltip>
      )}

      {/* ② 头部：头像 + 名称行（名称/内置徽标 + hover 淡入的使用按钮）+ 角色 */}
      <div className="flex items-start gap-3">
        <AgentAvatar src={avatarUrl(agent.avatar)} name={agent.agent_name} />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <Tooltip content={agent.agent_name} variant="multiline" wrapperClassName="block min-w-0 flex-1">
              <span className="block w-full truncate text-13 font-semibold text-[var(--color-text-primary)]">
                {agent.agent_name}
              </span>
            </Tooltip>
            {isBuiltin && (
              <span className="shrink-0 rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 text-11 text-[var(--color-text-tertiary)]">
                内置
              </span>
            )}
            <button
              onClick={(e) => {
                e.stopPropagation();
                onUse();
              }}
              className="shrink-0 rounded-sm bg-[var(--color-accent)] px-2.5 py-0.5 text-11 font-medium text-[var(--color-text-on-accent)] opacity-0 transition-[opacity,background-color] duration-[var(--duration-micro)] ease-[var(--ease-out)] hover:bg-[var(--color-accent-hover)] focus-visible:opacity-100 group-hover:opacity-100 group-focus-within:opacity-100"
            >
              使用
            </button>
          </div>
          <Tooltip content={agent.agent_role} variant="multiline" wrapperClassName="mt-0.5 block">
            <p className="truncate text-12 text-[var(--color-text-secondary)]">
              {agent.agent_role}
            </p>
          </Tooltip>
        </div>
      </div>

      <p className="mt-2 line-clamp-2 text-12 text-[var(--color-text-tertiary)]">{agent.agent_background}</p>

      <div className="mb-3 mt-2 flex flex-wrap gap-1">
        {agent.domain && (
          <span className="rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 text-11 text-[var(--color-text-tertiary)]">
            {agent.domain}
          </span>
        )}
        {agent.traits.slice(0, 3).map((t) => (
          <span
            key={t}
            className="rounded bg-[var(--color-bg-input)] px-1.5 py-0.5 text-11 text-[var(--color-text-tertiary)]"
          >
            {t}
          </span>
        ))}
      </div>

      {/* meta：技能数（未选 = 默认与主智能体工具集一致）+ 来源。
          UX 报告 V7：内置卡片头部已有「内置」徽标，meta 不再重复来源项
          （原「内置徽标 + 系统预置页脚」同卡双术语）。 */}
      <div className="mt-auto flex items-center gap-1.5 border-t border-[var(--color-border-default)] pt-2.5 text-11 text-[var(--color-text-quaternary)]">
        <span>{agent.skills.length ? `${agent.skills.length} 项技能` : "默认工具集"}</span>
        {!isBuiltin && (
          <>
            <span aria-hidden>·</span>
            <span>自建</span>
          </>
        )}
      </div>
    </div>
  );
}
