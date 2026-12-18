// 用量统计设置页：企业广场账号的积分总览、用量分布、逐条用量明细与积分流水（纵向流式布局）。
// 数据链路：useSquareCredits（余额/流水）+ useSquareUsage（days 窗口聚合）+ useSquareUsageLogs（逐条明细分页），
// 均经 sidecar square JWT 代理。非企业登录显示空态；「升级权益」为支付接入预留入口。
import { useState } from "react";
import {
  Gauge,
  Coins,
  TrendingUp,
  CalendarDays,
  Wallet,
  RefreshCw,
  AlertCircle,
  Loader2,
  Sparkles,
  ReceiptText,
  ScrollText,
  ChevronLeft,
  ChevronRight,
} from "lucide-react";

import { Tooltip } from "../../common/Tooltip";
import { useToastStore } from "../../../store/toastStore";
import { useAuthStore } from "../../../store/authStore";
import { setUsageDisplayMode, useUsageDisplayMode, type UsageDisplayMode } from "../../../hooks/useUsageDisplay";
import { useSquareCredits } from "../../../hooks/useSquareCredits";
import { useSquareUsage } from "../../../hooks/useSquareUsage";
import { useSquareUsageLogs } from "../../../hooks/useSquareUsageLogs";
import type { SquareCreditTransaction, SquareUsageLog } from "../../../types/enterprise";

/** 积分展示格式化：整数去小数、非整数保留两位并去尾零（MCR/1000 可能带小数）。 */
function formatCredits(v: number): string {
  return Number.isInteger(v) ? String(v) : v.toFixed(2).replace(/\.?0+$/, "");
}

/** MCR → 积分（1 积分 = 1000 MCR）。 */
function formatMcr(mcr: number): string {
  return formatCredits(mcr / 1000);
}

/** token 千分位（— 表示无数据）。 */
function formatNumber(n: number): string {
  return n.toLocaleString("en-US");
}

/** 流水事由中文映射（未收录原因原样展示）。 */
const REASON_LABELS: Record<string, string> = {
  consume: "模型调用",
  monthly_grant: "每月赠送",
  admin_grant: "管理员发放",
  admin_adjust: "管理员调整",
  expire: "过期清零",
  skill_publish: "技能发布",
  skill_usage: "技能使用",
};

function reasonLabel(reason: string): string {
  return REASON_LABELS[reason] ?? reason;
}

/** 调用类型中文映射（用量明细表「使用记录」列的非对话回退文案）。 */
const KIND_LABELS: Record<string, string> = {
  chat: "对话",
  embeddings: "向量化",
  image_generation: "图像生成",
  image_edit: "图像编辑",
  tts: "语音合成",
  transcription: "语音转写",
};

function kindLabel(kind: string): string {
  return KIND_LABELS[kind] ?? kind;
}

/** 时间展示：兼容 ISO 与 "YYYY-MM-DD HH:MM:SS"，解析失败回退原始截断。 */
function formatDateTime(raw: string): string {
  const d = new Date(raw.includes(" ") && !raw.includes("T") ? raw.replace(" ", "T") : raw);
  if (Number.isNaN(d.getTime())) return raw.slice(0, 16);
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mi = String(d.getMinutes()).padStart(2, "0");
  return `${d.getFullYear()}-${mm}-${dd} ${hh}:${mi}`;
}

/** 分段筛选（与个人中心排版偏好同款交互：即时生效，无独立提交）。 */
function Segmented<T extends number | string>({
  value,
  options,
  onChange,
}: {
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
}) {
  return (
    <div className="flex gap-0.5 rounded-sm bg-[var(--color-bg-active)] p-0.5">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          onClick={() => onChange(o.value)}
          className={`h-7 rounded-sm px-3 text-12 transition-colors ${
            value === o.value
              ? "bg-[var(--color-bg-panel)] font-semibold text-[var(--color-text-primary)] shadow-[0_1px_3px_rgba(0,0,0,0.10)]"
              : "font-medium text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
          }`}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

/** 用量统计分区卡：icon + 标题 + 可选右侧操作区。 */
function SectionShell({
  icon,
  title,
  action,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  action?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section className="surface-card p-5">
      <div className="mb-4 flex items-center gap-2">
        <h4 className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
          {icon}
          {title}
        </h4>
        {action && <div className="ml-auto">{action}</div>}
      </div>
      {children}
    </section>
  );
}

/** 分项条目行（参考图「分项积分」条目式）：icon tile + 标题描述 + 右侧数值。 */
function UsageEntry({
  icon,
  title,
  description,
  value,
  unit = "积分",
}: {
  icon: React.ReactNode;
  title: string;
  description: string;
  value: string;
  unit?: string;
}) {
  return (
    <div className="flex items-center gap-3 py-2.5 first:pt-0 last:pb-0">
      <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-sm bg-[var(--color-bg-active)] text-[var(--tone-amber)]">
        {icon}
      </div>
      <div className="min-w-0 flex-1">
        <div className="text-sm font-medium text-[var(--color-text-primary)]">{title}</div>
        <div className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{description}</div>
      </div>
      <div className="shrink-0 text-right">
        <span className="text-base font-semibold text-[var(--color-text-primary)]">{value}</span>
        <span className="ml-1 text-11 text-[var(--color-text-quaternary)]">{unit}</span>
      </div>
    </div>
  );
}

/** 缓存命中展示偏好（ADR-016 D5）：默认「详细」，本地即时生效并落 localStorage。
 *  与账号体系无关，故本地账号（下方空态）也照常可见。 */
const CACHE_DISPLAY_OPTIONS: { value: UsageDisplayMode; label: string }[] = [
  { value: "concise", label: "简洁" },
  { value: "detailed", label: "详细" },
];

function CacheDisplaySection() {
  const mode = useUsageDisplayMode();
  return (
    <SectionShell icon={<Gauge size={14} />} title="对话中的缓存命中">
      <p className="mb-3 text-xs leading-relaxed text-[var(--color-text-tertiary)]">
        命中率 = 缓存读取 ÷（未缓存输入 + 缓存读取 + 缓存写入），仅在本会话产生缓存活动时显示；
        无缓存活动（含历史会话回读）时整块隐藏，不显示 0%。
      </p>
      <div className="flex items-center gap-2">
        <Segmented value={mode} options={CACHE_DISPLAY_OPTIONS} onChange={setUsageDisplayMode} />
        <span className="text-xs text-[var(--color-text-tertiary)]">
          {mode === "concise" ? "仅显示命中百分比" : "显示百分比，并附读 / 写 / 未缓存输入明细"}
        </span>
      </div>
    </SectionShell>
  );
}

/** 非企业登录空态。 */
function EmptyState() {
  return (
    <section className="surface-card flex flex-col items-center gap-3 px-6 py-14 text-center">
      <div className="flex h-12 w-12 items-center justify-center rounded-full bg-[var(--color-bg-active)] text-[var(--color-text-tertiary)]">
        <Gauge size={22} />
      </div>
      <div className="text-sm font-semibold text-[var(--color-text-primary)]">
        企业广场账号专属
      </div>
      <p className="max-w-sm text-xs leading-relaxed text-[var(--color-text-tertiary)]">
        当前为本地账号，暂无积分与用量统计。登录企业广场账号后，可在此查看积分余额、按模型用量分布与消耗明细。
      </p>
    </section>
  );
}

/** 积分流水表格（最近 20 条）：时间 / 事由 / 积分变动（正负着色）/ 变动后余额。 */
function TransactionsTable({ items }: { items: SquareCreditTransaction[] }) {
  return (
    <div className="overflow-hidden rounded-md border border-[var(--color-border-subtle)]">
      <table className="w-full text-xs">
        <thead>
          <tr className="border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] text-left text-[var(--color-text-quaternary)]">
            <th className="px-3 py-2 font-medium">时间</th>
            <th className="px-3 py-2 font-medium">事由</th>
            <th className="px-3 py-2 text-right font-medium">积分变动</th>
            <th className="px-3 py-2 text-right font-medium">变动后余额</th>
          </tr>
        </thead>
        <tbody>
          {items.map((t) => {
            const positive = t.delta_mcr >= 0;
            return (
              <tr
                key={t.id}
                className="border-b border-[var(--color-border-subtle)] last:border-b-0 hover:bg-[var(--color-bg-hover)]"
              >
                <td className="whitespace-nowrap px-3 py-2 text-[var(--color-text-secondary)]">
                  {formatDateTime(t.created_at)}
                </td>
                <td className="px-3 py-2 text-[var(--color-text-secondary)]">
                  {reasonLabel(t.reason)}
                  {t.note && (
                    <span className="ml-1.5 text-11 text-[var(--color-text-quaternary)]">
                      {t.note}
                    </span>
                  )}
                </td>
                <td
                  className={`whitespace-nowrap px-3 py-2 text-right font-medium ${
                    positive ? "text-[var(--color-success)]" : "text-[var(--color-error)]"
                  }`}
                >
                  {positive ? "+" : "−"}
                  {formatMcr(Math.abs(t.delta_mcr))}
                </td>
                <td className="whitespace-nowrap px-3 py-2 text-right text-[var(--color-text-secondary)]">
                  {formatMcr(t.balance_after_mcr)}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

/** 用量明细行「使用记录」单元格：对话展示消息摘要，非对话展示调用类型。 */
function LogRecordCell({ log }: { log: SquareUsageLog }) {
  return (
    <div className="min-w-0">
      <div className="truncate text-[var(--color-text-primary)]">
        {log.prompt_snippet ?? kindLabel(log.kind)}
      </div>
      <div className="mt-0.5 text-11 text-[var(--color-text-quaternary)]">
        输入 {formatNumber(log.prompt_tokens)} · 输出 {formatNumber(log.completion_tokens)} tokens
      </div>
    </div>
  );
}

/** 逐条用量明细表：时间 / 使用记录 / 积分消耗 / 模型名称（时间倒序，服务端分页）。 */
function UsageLogsTable({ logs }: { logs: SquareUsageLog[] }) {
  return (
    <div className="overflow-hidden rounded-md border border-[var(--color-border-subtle)]">
      <table className="w-full text-xs">
        <thead>
          <tr className="border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] text-left text-[var(--color-text-quaternary)]">
            <th className="whitespace-nowrap px-3 py-2 font-medium">时间</th>
            <th className="px-3 py-2 font-medium">使用记录</th>
            <th className="whitespace-nowrap px-3 py-2 text-right font-medium">积分消耗</th>
            <th className="whitespace-nowrap px-3 py-2 text-right font-medium">模型名称</th>
          </tr>
        </thead>
        <tbody>
          {logs.map((log) => (
            <tr
              key={log.id}
              className="border-b border-[var(--color-border-subtle)] last:border-b-0 hover:bg-[var(--color-bg-hover)]"
            >
              <td className="whitespace-nowrap px-3 py-2 align-top text-[var(--color-text-secondary)]">
                {formatDateTime(log.ts)}
              </td>
              <td className="max-w-0 px-3 py-2 align-top">
                <LogRecordCell log={log} />
              </td>
              <td className="whitespace-nowrap px-3 py-2 text-right align-top font-medium text-[var(--color-text-primary)]">
                {log.pricing_status === "unpriced" && log.credits === 0 ? (
                  <span className="font-normal text-[var(--color-text-quaternary)]">未计价</span>
                ) : (
                  formatCredits(log.credits)
                )}
              </td>
              <td className="max-w-40 truncate whitespace-nowrap px-3 py-2 text-right align-top text-[var(--color-text-secondary)]">
                {log.model_id}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** 用量统计页（纵向流式）：总览大卡 → 本月构成 → 时间段用量（分布+趋势）→ 用量明细 → 积分流水。 */
export function UsageView() {
  const { addToast } = useToastStore();
  const { user } = useAuthStore();
  const {
    active: creditsActive,
    credits,
    loading: creditsLoading,
    error: creditsError,
    refresh: refreshCredits,
  } = useSquareCredits();
  const {
    active: usageActive,
    days,
    setDays,
    usage,
    loading: usageLoading,
    error: usageError,
    refresh: refreshUsage,
  } = useSquareUsage();
  const {
    active: logsActive,
    window: logsWindow,
    setWindow: setLogsWindow,
    page: logsPage,
    setPage: setLogsPage,
    totalPages: logsTotalPages,
    logs,
    total: logsTotal,
    loading: logsLoading,
    error: logsError,
    refresh: refreshLogs,
  } = useSquareUsageLogs();

  const [upgrading, setUpgrading] = useState(false);
  // 支付接入预留：升级入口暂以提示占位。
  const handleUpgrade = () => {
    setUpgrading(true);
    window.setTimeout(() => {
      setUpgrading(false);
      addToast("info", "即将上线", "权益升级与支付能力正在建设中，敬请期待。");
    }, 600);
  };

  if (!creditsActive || !usageActive || !logsActive) {
    return (
      <div className="flex h-full flex-col">
        <PageHeader />
        <div className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-3xl space-y-5">
            <CacheDisplaySection />
            <EmptyState />
          </div>
        </div>
      </div>
    );
  }

  const daily = usage?.daily ?? [];
  const byModel = usage?.by_model ?? [];
  const totalCalls = daily.reduce((s, d) => s + d.calls, 0);
  const totalTokens = daily.reduce((s, d) => s + d.tokens, 0);
  const totalCredits = daily.reduce((s, d) => s + d.credits, 0);
  const quota = credits?.default_monthly_credits ?? 0;
  const consumed = credits?.consumed_credits ?? 0;
  // 月度消耗占比（额度为 0 时不展示进度条）。
  const quotaRatio = quota > 0 ? Math.min(consumed / quota, 1) : 0;
  const dailyMax = Math.max(...daily.map((d) => d.credits), 0.0001);

  return (
    <div className="flex h-full flex-col">
      <PageHeader />

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-3xl space-y-5">
          {/* 缓存命中展示偏好（本地偏好，置于用量页首位，企业/本地账号都可见） */}
          <CacheDisplaySection />
          {/* 积分总览大卡：当前可用积分（大数字）+ 账期 + 右侧升级/刷新 */}
          <section className="surface-card p-6">
            {creditsError ? (
              <div className="flex items-center justify-between gap-3">
                <p className="flex min-w-0 items-center gap-1.5 text-xs text-[var(--color-error)]">
                  <AlertCircle size={13} className="shrink-0" />
                  <span className="min-w-0 truncate">{creditsError}</span>
                </p>
                <button
                  type="button"
                  onClick={() => void refreshCredits()}
                  disabled={creditsLoading}
                  className="btn btn-secondary btn-sm shrink-0"
                >
                  重试
                </button>
              </div>
            ) : (
              <div className="flex items-start justify-between gap-4">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="text-xs font-medium text-[var(--color-text-tertiary)]">
                      当前可用积分
                    </span>
                    {credits && (
                      <span className="rounded-full bg-[var(--color-bg-active)] px-2 py-px text-11 font-medium text-[var(--color-text-quaternary)]">
                        {credits.month} 账期
                      </span>
                    )}
                  </div>
                  {creditsLoading && !credits ? (
                    <div className="mt-2 h-9 w-28 animate-pulse rounded-sm bg-[var(--color-bg-active)]" />
                  ) : (
                    <div className="mt-1 flex items-baseline gap-1.5">
                      <span className="text-4xl font-semibold tracking-tight text-[var(--color-text-primary)]">
                        {credits ? formatCredits(credits.balance_credits) : "—"}
                      </span>
                      <span className="text-xs text-[var(--color-text-tertiary)]">积分</span>
                    </div>
                  )}
                  <div className="mt-2 text-11 text-[var(--color-text-quaternary)]">
                    本月发放 {formatCredits(credits?.granted_credits ?? 0)} · 已消耗{" "}
                    {formatCredits(consumed)} · 月度额度 {formatCredits(quota)}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  <button
                    type="button"
                    onClick={handleUpgrade}
                    disabled={upgrading}
                    className="btn btn-primary btn-sm"
                    // eslint-disable-next-line ava-style/no-native-title -- 功能入口悬浮说明
                    title="权益升级（支付能力预留入口）"
                  >
                    {upgrading ? (
                      <Loader2 size={14} className="animate-spin" />
                    ) : (
                      <Sparkles size={14} />
                    )}
                    升级权益
                  </button>
                  <Tooltip content="刷新积分" side="top">
                    <button
                      type="button"
                      onClick={() => void refreshCredits()}
                      disabled={creditsLoading}
                      aria-label="刷新积分"
                      className="rounded-md p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)] disabled:opacity-50"
                    >
                      <RefreshCw
                        size={14}
                        className={creditsLoading ? "animate-spin" : undefined}
                      />
                    </button>
                  </Tooltip>
                </div>
              </div>
            )}
            {/* 月度消耗进度（额度 > 0 时展示） */}
            {quota > 0 && (
              <div className="mt-4">
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--color-bg-active)]">
                  <div
                    className="h-full rounded-full bg-[var(--color-accent)] transition-[width] duration-[var(--duration-slow)]"
                    style={{ width: `${quotaRatio * 100}%` }}
                  />
                </div>
                <div className="mt-1.5 flex justify-between text-11 text-[var(--color-text-quaternary)]">
                  <span>本月已用 {formatCredits(consumed)}</span>
                  <span>额度 {formatCredits(quota)}</span>
                </div>
              </div>
            )}
          </section>

          {/* 本月积分构成：发放 / 消耗 / 额度 条目式 */}
          <SectionShell icon={<Coins size={14} />} title="本月积分构成">
            <div className="divide-y divide-[var(--color-border-subtle)]">
              <UsageEntry
                icon={<CalendarDays size={16} />}
                title="本月发放"
                description={`${credits?.month ?? "—"} 账期累计入账`}
                value={formatCredits(credits?.granted_credits ?? 0)}
              />
              <UsageEntry
                icon={<TrendingUp size={16} />}
                title="本月消耗"
                description="模型调用与技能使用累计出账"
                value={formatCredits(consumed)}
              />
              <UsageEntry
                icon={<Wallet size={16} />}
                title="月度额度"
                description="新账号默认每月赠送的积分额度"
                value={formatCredits(quota)}
              />
            </div>
          </SectionShell>

          {/* 时间段用量：筛选（今天/7天/30天）+ 汇总 + 按日趋势 + 按模型分布 */}
          <SectionShell
            icon={<Gauge size={14} />}
            title="用量统计"
            action={
              <Segmented
                value={days}
                onChange={setDays}
                options={[
                  { value: 1, label: "今天" },
                  { value: 7, label: "7 天" },
                  { value: 30, label: "30 天" },
                ]}
              />
            }
          >
            {usageError ? (
              <div className="flex items-center justify-between gap-3">
                <p className="flex min-w-0 items-center gap-1.5 text-xs text-[var(--color-error)]">
                  <AlertCircle size={13} className="shrink-0" />
                  <span className="min-w-0 truncate">{usageError}</span>
                </p>
                <button
                  type="button"
                  onClick={() => void refreshUsage()}
                  disabled={usageLoading}
                  className="btn btn-secondary btn-sm shrink-0"
                >
                  重试
                </button>
              </div>
            ) : (
              <>
                <div className="flex flex-wrap items-center gap-x-6 gap-y-2">
                  <Metric label="调用次数" value={usageLoading && !usage ? "—" : formatNumber(totalCalls)} unit="次" />
                  <Metric label="Token 总量" value={usageLoading && !usage ? "—" : formatNumber(totalTokens)} />
                  <Metric
                    label="积分消耗"
                    value={usageLoading && !usage ? "—" : formatCredits(totalCredits)}
                    unit="积分"
                  />
                </div>

                {/* 按日趋势迷你柱状图（hover 经 title 提示当日明细） */}
                {daily.length > 0 && (
                  <div className="mt-4">
                    <div className="mb-1.5 text-11 font-medium text-[var(--color-text-quaternary)]">
                      每日积分消耗
                    </div>
                    <div className="flex h-16 items-end gap-1">
                      {daily.map((d) => (
                        <Tooltip
                          key={d.day}
                          content={`${d.day} · ${formatCredits(d.credits)} 积分 · ${d.calls} 次`}
                          side="top"
                        >
                          <div className="group flex h-full flex-1 cursor-default items-end">
                            <div
                              className="w-full rounded-t-sm bg-[var(--color-accent-subtle)] transition-colors group-hover:bg-[var(--color-accent)]"
                              style={{
                                height: `${Math.max(6, (d.credits / dailyMax) * 100)}%`,
                              }}
                            />
                          </div>
                        </Tooltip>
                      ))}
                    </div>
                  </div>
                )}

                {/* 按模型分布 */}
                <div className="mt-4">
                  <div className="mb-1.5 text-11 font-medium text-[var(--color-text-quaternary)]">
                    按模型分布
                  </div>
                  {byModel.length === 0 ? (
                    <div className="rounded-md border border-dashed border-[var(--color-border-subtle)] px-3 py-6 text-center text-xs text-[var(--color-text-tertiary)]">
                      该时间段内暂无模型调用记录
                    </div>
                  ) : (
                    <div className="divide-y divide-[var(--color-border-subtle)] overflow-hidden rounded-md border border-[var(--color-border-subtle)]">
                      {byModel.map((m) => (
                        <div
                          key={m.model_id}
                          className="flex items-center gap-3 px-3 py-2.5"
                        >
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-13 font-medium text-[var(--color-text-primary)]">
                              {m.model_id}
                            </div>
                            <div className="mt-0.5 text-11 text-[var(--color-text-quaternary)]">
                              {formatNumber(m.calls)} 次调用 · {formatNumber(m.tokens)} tokens
                              {m.unpriced_calls > 0 && ` · ${m.unpriced_calls} 次未计价`}
                            </div>
                          </div>
                          <div className="shrink-0 text-right">
                            <span className="text-sm font-semibold text-[var(--color-text-primary)]">
                              {formatCredits(m.credits)}
                            </span>
                            <span className="ml-1 text-11 text-[var(--color-text-quaternary)]">
                              积分
                            </span>
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </>
            )}
          </SectionShell>

          {/* 逐条用量明细：时间窗筛选 + 分页表格（时间/使用记录/积分消耗/模型名称） */}
          <SectionShell
            icon={<ScrollText size={14} />}
            title="用量明细"
            action={
              <div className="flex items-center gap-3">
                <Segmented
                  value={logsWindow}
                  onChange={setLogsWindow}
                  options={[
                    { value: 0, label: "今天" },
                    { value: 7, label: "7 天" },
                    { value: 30, label: "30 天" },
                  ]}
                />
                <Tooltip content="刷新明细" side="top">
                  <button
                    type="button"
                    onClick={refreshLogs}
                    disabled={logsLoading}
                    aria-label="刷新用量明细"
                    className="rounded-md p-1 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)] disabled:opacity-50"
                  >
                    <RefreshCw size={13} className={logsLoading ? "animate-spin" : undefined} />
                  </button>
                </Tooltip>
              </div>
            }
          >
            {logsError ? (
              <div className="flex items-center justify-between gap-3">
                <p className="flex min-w-0 items-center gap-1.5 text-xs text-[var(--color-error)]">
                  <AlertCircle size={13} className="shrink-0" />
                  <span className="min-w-0 truncate">{logsError}</span>
                </p>
                <button
                  type="button"
                  onClick={refreshLogs}
                  disabled={logsLoading}
                  className="btn btn-secondary btn-sm shrink-0"
                >
                  重试
                </button>
              </div>
            ) : logsLoading && logs.length === 0 ? (
              <div className="space-y-2">
                {[0, 1, 2].map((i) => (
                  <div key={i} className="h-9 animate-pulse rounded-sm bg-[var(--color-bg-active)]" />
                ))}
              </div>
            ) : logs.length === 0 ? (
              <div className="rounded-md border border-dashed border-[var(--color-border-subtle)] px-3 py-6 text-center text-xs text-[var(--color-text-tertiary)]">
                该时间段内暂无调用明细
              </div>
            ) : (
              <>
                <UsageLogsTable logs={logs} />
                {/* 分页：服务端分页（每页 20 条） */}
                <div className="mt-3 flex items-center justify-between">
                  <span className="text-11 text-[var(--color-text-quaternary)]">
                    共 {formatNumber(logsTotal)} 条 · 第 {logsPage}/{logsTotalPages} 页
                  </span>
                  <div className="flex items-center gap-1">
                    <Tooltip content="上一页" side="top">
                      <button
                        type="button"
                        onClick={() => setLogsPage(logsPage - 1)}
                        disabled={logsPage <= 1 || logsLoading}
                        aria-label="上一页"
                        className="rounded-md border border-[var(--color-border-subtle)] p-1 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
                      >
                        <ChevronLeft size={13} />
                      </button>
                    </Tooltip>
                    <Tooltip content="下一页" side="top">
                      <button
                        type="button"
                        onClick={() => setLogsPage(logsPage + 1)}
                        disabled={logsPage >= logsTotalPages || logsLoading}
                        aria-label="下一页"
                        className="rounded-md border border-[var(--color-border-subtle)] p-1 text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-active)] hover:text-[var(--color-text-primary)] disabled:opacity-40"
                      >
                        <ChevronRight size={13} />
                      </button>
                    </Tooltip>
                  </div>
                </div>
              </>
            )}
          </SectionShell>

          {/* 积分流水（最近 20 条） */}
          <SectionShell
            icon={<ReceiptText size={14} />}
            title="积分流水"
            action={
              <span className="text-11 text-[var(--color-text-quaternary)]">
                最近 {credits?.transactions?.length ?? 0} 条
              </span>
            }
          >
            {(credits?.transactions?.length ?? 0) === 0 ? (
              <div className="rounded-md border border-dashed border-[var(--color-border-subtle)] px-3 py-6 text-center text-xs text-[var(--color-text-tertiary)]">
                暂无积分流水记录
              </div>
            ) : (
              <TransactionsTable items={credits?.transactions ?? []} />
            )}
          </SectionShell>

          <p className="pb-2 text-center text-11 text-[var(--color-text-quaternary)]">
            数据由企业广场统一计费 · {user?.nickname ? `${user.nickname} 的` : ""}账号用量概览
          </p>
        </div>
      </div>
    </div>
  );
}

/** 汇总指标块（label + 数值 + 可选单位）。 */
function Metric({
  label,
  value,
  unit,
}: {
  label: string;
  value: string;
  unit?: string;
}) {
  return (
    <div>
      <div className="text-11 text-[var(--color-text-quaternary)]">{label}</div>
      <div className="mt-0.5 flex items-baseline gap-1">
        <span className="text-lg font-semibold text-[var(--color-text-primary)]">{value}</span>
        {unit && <span className="text-11 text-[var(--color-text-tertiary)]">{unit}</span>}
      </div>
    </div>
  );
}

/** 页头（与个人中心同款）：图标 + 标题 + 副标题。 */
function PageHeader() {
  return (
    <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
      <div className="flex items-center gap-3">
        <div className="flex h-9 w-9 items-center justify-center rounded-sm bg-[var(--tone-amber-subtle)] text-[var(--tone-amber)]">
          <Gauge size={16} />
        </div>
        <div>
          <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">用量统计</h2>
          <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
            积分余额、用量分布与消耗明细 · 数据由企业广场统一计费
          </p>
        </div>
      </div>
    </div>
  );
}
