// 主视图平铺模型表格的行（设计文档 §5.1）：
// 一行 = kind 徽章 + 显示名 + model_id（等宽小字）+ 能力 chips + 服务商列 + 价格摘要 + 操作列。
// 内置行（ava_square 登录企业账号后下发）只读：操作列仅保留「设为对话默认」
// （不可编辑/删除/测试，无 API Key 概念）；自定义行（用户手动添加的全部模型）
// = 默认/测试/编辑/删除/启用开关。
// 样式一律 design token（规范 §6.5），禁硬编码色值。
import { Building2, Coins, FileText, Image as ImageIcon, RefreshCw, Star, Trash2, Wrench } from "lucide-react";
import type { ModelRecordDTO } from "../../../types/models";
import { modelKindLabel } from "../../../utils/modelKindLabels";
import { Tooltip } from "../../common/Tooltip";

/** 行 / 列头共用的三列网格模板（模型 | 服务商 | 操作）。 */
export const MODEL_GRID_CLASS = "grid grid-cols-[minmax(0,1fr)_150px_210px] items-center gap-3";

/** 测试时间格式化（ISO-8601 → 本地可读；解析失败回退空串）。 */
export function formatTestTime(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toLocaleString();
}

export interface ModelRowActions {
  onOpenDetail: (record: ModelRecordDTO) => void;
  onSetDefault: (record: ModelRecordDTO) => void;
  onTest: (record: ModelRecordDTO) => void;
  onEdit: (record: ModelRecordDTO) => void;
  onDelete: (record: ModelRecordDTO) => void;
  /** 模型级启用开关（P1-g-5：PATCH enabled）。 */
  onToggleEnabled: (record: ModelRecordDTO) => void;
}

interface ModelRowProps extends ModelRowActions {
  record: ModelRecordDTO;
  /** 服务商列显示名（预设 display_name；custom 占位行 =「自定义」）。 */
  providerLabel: string;
  isDefault: boolean;
  /** 是否可管理（自定义行 true / ava_square 内置行 false，未接入前恒 true）。 */
  canManage: boolean;
}

function ActionIconBtn(props: { title: string; onClick: () => void; children: React.ReactNode }) {
  return (
    <Tooltip content={props.title} side="top">
      <button
        type="button"
        aria-label={props.title}
        onClick={(e) => {
          e.stopPropagation();
          props.onClick();
        }}
        className="flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
      >
        {props.children}
      </button>
    </Tooltip>
  );
}

export function ModelRow({ record, providerLabel, isDefault, canManage, onOpenDetail, onSetDefault, onTest, onEdit, onDelete, onToggleEnabled }: ModelRowProps) {
  const caps = record.capabilities ?? null;
  const prices = record.entry.prices ?? [];
  const firstPrice = prices.find((p) => p.price_text && p.price_text.trim().length > 0) || prices[0];
  const priceText = firstPrice?.price_text ?? null;
  const isChat = record.kind === "chat";
  const showPriceSummary = priceText != null && (prices.length > 1 || !isChat);
  // 内置行展示上下文窗口（企业平台下发元数据）；token 数 ≥1024 按 K 缩写。
  const ctxWindow = !canManage ? record.entry.context_window : undefined;
  const ctxLabel =
    ctxWindow != null && ctxWindow >= 1024
      ? `${Math.round(ctxWindow / 1024)}K`
      : ctxWindow != null
        ? String(ctxWindow)
        : null;

  return (
    <div
      role="button"
      tabIndex={0}
      onClick={() => onOpenDetail(record)}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpenDetail(record);
        }
      }}
      className={`${MODEL_GRID_CLASS} cursor-pointer rounded-lg border border-transparent px-3 py-2.5 transition-colors hover:bg-[var(--color-bg-settings-soft)] theme-transition`}
    >
      {/* 列 1：模型（kind 徽章 + 显示名 + model_id + 能力 chips + 价格摘要） */}
      <div className="min-w-0">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
          <span className="shrink-0 rounded bg-[var(--color-accent-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-accent)]">
            {modelKindLabel(record.kind)}
          </span>
          {/* 平台内置徽标（F2）：ava_square 下发、只读 */}
          {!canManage && (
            <Tooltip content="平台内置模型：登录企业账号后由平台统一下发，只读" side="top">
              <span className="flex shrink-0 items-center gap-0.5 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)]">
                <Building2 size={10} /> 内置
              </span>
            </Tooltip>
          )}
          <span className="truncate text-sm font-semibold text-[var(--color-text-primary)]">{record.displayName}</span>
          {isDefault && (
            <span className="shrink-0 rounded border border-[var(--color-accent-muted)]/50 bg-[var(--color-accent-subtle)]/60 px-1.5 py-0.5 text-11 font-semibold text-[var(--color-accent)]">
              默认
            </span>
          )}
          {/* 连通性测试状态徽章（P1-4：结果落库后行内常驻，替代一次性 toast）。
              内置行不可测试（A8 禁改），不展示「未测试」占位。 */}
          {record.lastTestOk != null && (
            <Tooltip
              content={record.lastTestAt ? `最近测试：${formatTestTime(record.lastTestAt)}` : "已测试"}
              side="top"
            >
              <span
                className={`shrink-0 rounded px-1.5 py-0.5 text-11 font-semibold ${
                  record.lastTestOk
                    ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                    : "bg-[var(--color-error-subtle)] text-[var(--color-error)]"
                }`}
              >
                {record.lastTestOk ? "正常" : "未连通"}
              </span>
            </Tooltip>
          )}
          {record.lastTestOk == null && canManage && (
            <Tooltip content="尚未测试该模型连通性，点击操作列「测试」验证" side="top">
              <span className="shrink-0 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-medium text-[var(--color-text-tertiary)]">
                未测试
              </span>
            </Tooltip>
          )}
          {ctxLabel && (
            <Tooltip content={`上下文窗口 ${ctxWindow} tokens`} side="top">
              <span className="shrink-0 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-medium text-[var(--color-text-secondary)]">
                {ctxLabel} ctx
              </span>
            </Tooltip>
          )}
          {caps?.tools && (
            <Tooltip content="支持工具调用" side="top">
              <span className="flex items-center gap-0.5 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-medium text-[var(--color-text-secondary)]">
                <Wrench size={10} /> 工具
              </span>
            </Tooltip>
          )}
          {caps?.vision && (
            <Tooltip content="支持图片输入" side="top">
              <span className="flex items-center gap-0.5 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-medium text-[var(--color-text-secondary)]">
                <ImageIcon size={10} /> 视觉
              </span>
            </Tooltip>
          )}
          {caps?.pdf && (
            <Tooltip content="支持 PDF 输入" side="top">
              <span className="flex items-center gap-0.5 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-medium text-[var(--color-text-secondary)]">
                <FileText size={10} /> PDF
              </span>
            </Tooltip>
          )}
          {showPriceSummary && (
            <Tooltip content={`价格 · 共 ${prices.length} 档，点击行查看详情`} side="top">
              <span className="flex items-center gap-1 rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-medium text-[var(--color-text-secondary)]">
                <Coins size={10} /> {priceText}
                {prices.length > 1 ? ` +${prices.length - 1}` : ""}
              </span>
            </Tooltip>
          )}
        </div>
        {/* 平台内置模型不暴露来源信息：平台下发的 model_id 可能携带上游端点前缀，仅自定义行展示 */}
        {canManage && (
          <Tooltip content={record.id} variant="multiline" side="top" wrapperClassName="block min-w-0">
            <div className="mt-0.5 truncate font-mono text-11 text-[var(--color-text-tertiary)]">
              {record.modelId}
            </div>
          </Tooltip>
        )}
      </div>

      {/* 列 2：服务商（行内元数据，不做分组视图） */}
      <Tooltip content={record.providerName} side="top" wrapperClassName="block min-w-0">
        <div className="truncate text-xs font-medium text-[var(--color-text-secondary)]">
          {providerLabel}
        </div>
      </Tooltip>

      {/* 列 3：操作（内置行只读 = 仅「设为对话默认」；自定义行 = 默认/测试/编辑/删除/启用开关） */}
      <div className="flex items-center justify-end gap-1">
        {canManage ? (
          <>
            {isChat && !isDefault && (
              <ActionIconBtn title="设为对话默认" onClick={() => onSetDefault(record)}>
                <Star size={13} />
              </ActionIconBtn>
            )}
            <ActionIconBtn title="测试该模型连通性" onClick={() => onTest(record)}>
              <RefreshCw size={13} />
            </ActionIconBtn>
            <ActionIconBtn title="编辑模型" onClick={() => onEdit(record)}>
              <Wrench size={13} />
            </ActionIconBtn>
            <ActionIconBtn title="删除模型" onClick={() => onDelete(record)}>
              <Trash2 size={13} className="hover:text-[var(--color-error)]" />
            </ActionIconBtn>
            <Tooltip content={record.enabled ? "已启用，点击禁用" : "已禁用，点击启用"} side="top" wrapperClassName="inline-flex shrink-0">
              <button
                type="button"
                aria-label={record.enabled ? "已启用，点击禁用" : "已禁用，点击启用"}
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleEnabled(record);
                }}
                className={`relative h-4 w-7 cursor-pointer rounded-full transition-colors ${
                  record.enabled
                    ? "bg-[var(--color-accent)]"
                    : "border border-[var(--color-border-default)] bg-[var(--color-bg-hover)]"
                }`}
              >
                <span
                  className={`absolute top-1/2 h-3 w-3 -translate-y-1/2 rounded-full transition-all ${
                    record.enabled
                      ? "right-0.5 bg-[var(--color-text-on-accent)]"
                      : "left-0.5 bg-[var(--color-text-tertiary)]"
                  }`}
                />
              </button>
            </Tooltip>
          </>
        ) : isChat && !isDefault ? (
          <ActionIconBtn title="设为对话默认" onClick={() => onSetDefault(record)}>
            <Star size={13} />
          </ActionIconBtn>
        ) : (
          <Tooltip content="平台内置模型，仅可设为对话默认" side="top">
            <span className="pr-2 text-sm text-[var(--color-text-quaternary)]">
              -
            </span>
          </Tooltip>
        )}
      </div>
    </div>
  );
}
