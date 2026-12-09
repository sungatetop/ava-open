// 主视图平铺模型表格（设计文档 §5.1）：列 = 模型 | 服务商 | 操作。
// 数据 = catalog store 的平铺记录（调用方已完成搜索 + kind chips 过滤），
// 按来源拆「内置 / 自定义」两个可折叠分区（分区是展示态聚合，不是实体）。
// 内置 = ava_square 下发的内置模型（登录企业账号后自动注入，只读：组级无
// 刷新/改 Key/删除，行级仅可设为对话默认）；自定义 = 用户手动添加的全部模型
// （经预置服务商添加也算自定义）。
// 每个分区内按服务商聚合出分组级行动区（P1-g-3）：生效协议徽章（继承/覆盖分色）+
// 预置/自定义标注 + 「更新 Key」「删除服务商行」（预置行删除 = 仅批量删模型）。
import { useState } from "react";
import { Cpu, KeyRound, Loader2, RefreshCw, Trash2 } from "lucide-react";
import type { ModelRecordDTO } from "../../../types/models";
import { ModelRow, MODEL_GRID_CLASS, formatTestTime, type ModelRowActions } from "./ModelRow";
import { SourceSectionHeader } from "./SourceSectionHeader";
import { Tooltip } from "../../common/Tooltip";

interface ModelTableProps extends ModelRowActions {
  /** 已过滤（搜索 + kind chips）的平铺记录。 */
  records: ModelRecordDTO[];
  defaultModel: string;
  providerLabelOf: (providerName: string) => string;
  /** 空态文案（区分「无模型」与「无匹配」）。 */
  emptyHint: string;
  /** 组级动作（P1-g-3）：更新组密钥 / 删除服务商组。 */
  onUpdateGroupKey: (providerName: string) => void;
  onDeleteGroup: (providerName: string, builtin: boolean) => void;
  /** 组级「刷新目录」（P1-5）：拉取服务商目录并 upsert 合并（只增改不删）。 */
  onSyncGroup: (providerName: string) => void;
  /** 正在刷新目录的组名（按钮转圈 + 防重复点击）。 */
  syncingGroup: string | null;
}

/** 分区内的服务商聚合组（展示态，不是实体）。 */
interface ProviderGroup {
  providerName: string;
  /** 归属服务商行是否预置种子（预置行不可删：组级删除仅批量删模型）。 */
  builtin: boolean;
  models: ModelRecordDTO[];
  /** 组内生效协议集合（去重）。 */
  protocols: string[];
  /** 是否存在模型级协议覆盖。 */
  hasProtocolOverride: boolean;
  /** 组内任一模型持有掩码密钥 → 已配置（P2-⑤）。 */
  keyConfigured: boolean;
  /** 组内最大 lastTestAt（ISO-8601 字典序即时间序；null = 从未测试）。 */
  lastTestAt: string | null;
}

function groupByProvider(items: ModelRecordDTO[]): ProviderGroup[] {
  const map = new Map<string, ProviderGroup>();
  for (const r of items) {
    let g = map.get(r.providerName);
    if (!g) {
      g = {
        providerName: r.providerName,
        builtin: r.providerBuiltin === true,
        models: [],
        protocols: [],
        hasProtocolOverride: false,
        keyConfigured: false,
        lastTestAt: null,
      };
      map.set(r.providerName, g);
    }
    g.models.push(r);
    const proto = r.effective?.protocol || r.protocol || "继承";
    if (!g.protocols.includes(proto)) g.protocols.push(proto);
    if (r.effective?.protocol_source === "model") g.hasProtocolOverride = true;
    if (r.apiKeyMasked) g.keyConfigured = true;
    if (r.lastTestAt && (!g.lastTestAt || r.lastTestAt > g.lastTestAt)) g.lastTestAt = r.lastTestAt;
  }
  return [...map.values()];
}

export function ModelTable({
  records,
  defaultModel,
  providerLabelOf,
  emptyHint,
  onUpdateGroupKey,
  onDeleteGroup,
  onSyncGroup,
  syncingGroup,
  ...actions
}: ModelTableProps) {
  const [collapsed, setCollapsed] = useState<{ builtin: boolean; custom: boolean }>({ builtin: false, custom: false });
  const toggle = (key: "builtin" | "custom") => setCollapsed((s) => ({ ...s, [key]: !s[key] }));

  const builtin = records.filter((r) => r.source === "builtin");
  const custom = records.filter((r) => r.source === "custom");

  if (records.length === 0) {
    return (
      <div className="empty-state compact">
        <div className="es-ico">
          <Cpu size={18} />
        </div>
        <div className="es-title">{emptyHint}</div>
      </div>
    );
  }

  const renderGroupHeader = (g: ProviderGroup, isBuiltinSection: boolean) => (
    <div
      key={`g-${g.providerName}`}
      className="mt-1.5 flex items-center gap-2 rounded-md bg-[var(--color-bg-settings-soft)] px-3 py-1.5 theme-transition"
    >
      <span className="truncate text-xs font-bold text-[var(--color-text-primary)]">{providerLabelOf(g.providerName)}</span>
      {/* 生效协议徽章：全组继承 = 中性色；存在模型级覆盖 = 强调色 */}
      <Tooltip content={g.hasProtocolOverride ? "存在模型级 API 格式覆盖" : "API 格式继承服务商行"} side="top">
        <span
          className={`shrink-0 rounded px-1.5 py-0.5 text-11 font-semibold ${
            g.hasProtocolOverride
              ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
              : "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]"
          }`}
        >
          {g.hasProtocolOverride ? "覆盖" : "继承"} · {g.protocols.join(" / ")}
        </span>
      </Tooltip>
      {/* 组标注（UX 报告缺陷⑩）：标注对象是服务商行——内置分区 =「平台内置」
          （ava_square 下发、只读，无服务商行实体）；「预置服务商」= 平台预置种子
          （行不可删，仅批量删模型），「自定义服务商」= 用户自建；与模型来源分区
          「内置/自定义」（source 字段，指模型条目来源）区分口径 */}
      <span
        className={`shrink-0 rounded px-1.5 py-0.5 text-11 font-semibold ${
          isBuiltinSection || g.builtin
            ? "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]"
            : "bg-[var(--color-accent-subtle)]/60 text-[var(--color-accent)]"
        }`}
      >
        {isBuiltinSection ? "平台内置" : g.builtin ? "预置服务商" : "自定义服务商"}
      </span>
      <span className="shrink-0 text-11 text-[var(--color-text-quaternary)]">{g.models.length} 条模型</span>
      {/* 组级 Key 状态（P2-⑤）：组内任一模型有掩码键 = 已配置。
          内置分区无密钥概念（鉴权走企业登录态），不展示 Key 徽章与最近测试。 */}
      {!isBuiltinSection && (
        <>
          <Tooltip content={g.keyConfigured ? "该组已配置 API 密钥" : "该组尚未配置 API 密钥"} side="top">
            <span
              className={`shrink-0 rounded px-1.5 py-0.5 text-11 font-semibold ${
                g.keyConfigured
                  ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                  : "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]"
              }`}
            >
              {g.keyConfigured ? "已配置" : "未配置"} Key
            </span>
          </Tooltip>
          {/* 组级最近测试时间（P2-⑤）：组内最大 lastTestAt */}
          {g.lastTestAt && (
            <Tooltip content="组内最近一次连通性测试时间" side="top">
              <span className="shrink-0 text-11 text-[var(--color-text-quaternary)]">
                最近测试 {formatTestTime(g.lastTestAt)}
              </span>
            </Tooltip>
          )}
        </>
      )}
      <div className="ml-auto flex items-center gap-0.5">
        {/* 内置分区只读（A8）：无刷新目录 / 更新 Key / 删除入口 */}
        {isBuiltinSection ? (
          <span className="text-11 text-[var(--color-text-quaternary)]">只读</span>
        ) : (
          <>
            <Tooltip content="从服务商拉取最新模型目录并合并（只增改不删）" side="top">
              <button
                type="button"
                aria-label="刷新该组模型目录"
                onClick={() => onSyncGroup(g.providerName)}
                disabled={syncingGroup === g.providerName}
                className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)] disabled:cursor-not-allowed disabled:opacity-50"
              >
                {syncingGroup === g.providerName ? <Loader2 size={12} className="animate-spin" /> : <RefreshCw size={12} />}
              </button>
            </Tooltip>
            <Tooltip content="更新该组全部模型的 API 密钥" side="top">
              <button
                type="button"
                aria-label="更新该组全部模型的 API 密钥"
                onClick={() => onUpdateGroupKey(g.providerName)}
                className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
              >
                <KeyRound size={12} />
              </button>
            </Tooltip>
            <Tooltip content={g.builtin ? "批量删除该组模型（预置服务商行保留）" : "删除该组模型与服务商行"} side="top">
              <button
                type="button"
                aria-label={g.builtin ? "批量删除该组模型（预置服务商行保留）" : "删除该组模型与服务商行"}
                onClick={() => onDeleteGroup(g.providerName, g.builtin)}
                className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]"
              >
                <Trash2 size={12} />
              </button>
            </Tooltip>
          </>
        )}
      </div>
    </div>
  );

  const renderSection = (key: "builtin" | "custom", title: string, items: ModelRecordDTO[], hint?: string) => {
    if (items.length === 0) return null;
    const groups = groupByProvider(items);
    const isBuiltinSection = key === "builtin";
    return (
      <div key={key}>
        <SourceSectionHeader
          title={title}
          count={items.length}
          collapsed={collapsed[key]}
          onToggle={() => toggle(key)}
          hint={hint}
        />
        {!collapsed[key] && (
          <div className="mt-1 space-y-0.5 pl-1">
            {groups.map((g) => (
              <div key={g.providerName}>
                {renderGroupHeader(g, isBuiltinSection)}
                {g.models.map((r) => (
                  <ModelRow
                    key={r.id}
                    record={r}
                    providerLabel={providerLabelOf(r.providerName)}
                    isDefault={defaultModel === r.id}
                    canManage={!isBuiltinSection}
                    {...actions}
                  />
                ))}
              </div>
            ))}
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="space-y-4">
      {/* 列头（与行共用同一网格模板） */}
      <div className={`${MODEL_GRID_CLASS} border-b border-[var(--color-border-subtle)] px-3 pb-2`}>
        <div className="text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">模型</div>
        <div className="text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">服务商</div>
        <div className="text-right text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">操作</div>
      </div>
      {renderSection("builtin", "内置", builtin, "登录企业账号后由平台（ava_square）统一下发，只读")}
      {renderSection("custom", "自定义", custom, "手动添加的模型（预置服务商 / 自定义服务商）")}
    </div>
  );
}
