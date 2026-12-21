// 模型详情模态窗口（设计文档 §5.1 P0-c-4）：从 ModelRow 点行打开，统一走 Modal 壳
// （居中模态，Esc / 遮罩 / 右上角 × 关闭，与其他模型引擎弹窗一致）。
// 展示请求三要素（服务商 / 生效 base_url / Key 来源）、来源、能力全量、价格表、
// 采样参数与 raw 快照（只读折叠）；「测试」结构化结果区 P0 占位，P1-c 起接模型级端点。
import { useEffect, useState } from "react";
import { Coins, Hash, Info } from "lucide-react";
import type { ModelPrice, ModelRecordDTO, ProviderRowDTO } from "../../../types/models";
import { modelKindLabel } from "../../../utils/modelKindLabels";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";

interface ModelDetailPanelProps {
  record: ModelRecordDTO | null;
  /** 归属服务商行（继承基线元数据；custom 占位行也有）。 */
  providerRow: ProviderRowDTO | undefined;
  onClose: () => void;
}

function fmtNum(v: number | null | undefined, unit = "tokens"): string | null {
  if (v == null) return null;
  if (v >= 1_000_000) return `${(v / 1_000_000).toFixed(1)}M ${unit}`;
  if (v >= 1024) return `${Math.round(v / 1024)}K ${unit}`;
  return `${v} ${unit}`;
}

function stringifyRaw(v: unknown): string {
  try {
    return typeof v === "string" ? v : JSON.stringify(v, null, 2);
  } catch {
    return String(v);
  }
}

function PriceBadge({ price }: { price: ModelPrice }) {
  const label =
    price.price_text ||
    [price.name || price.kind || null, price.price != null ? `${price.price}` : null, price.unit ? `/${price.unit}` : null]
      .filter(Boolean)
      .join(" ") ||
    "价格档位";
  const tip =
    [price.kind && `类型: ${price.kind}`, price.name && `档位: ${price.name}`, price.time_band && `时段: ${price.time_band}`]
      .filter(Boolean)
      .join(" · ") || label;
  return (
    <Tooltip content={tip} variant="multiline" side="top">
      <span className="rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-hover)] px-2 py-1 text-11 font-medium text-[var(--color-text-secondary)]">
        {label}
      </span>
    </Tooltip>
  );
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-start gap-3 border-b border-dashed border-[var(--color-border-subtle)] py-1.5 last:border-b-0">
      <dt className="w-24 shrink-0 pt-0.5 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)]">{label}</dt>
      <dd className="min-w-0 flex-1 text-xs text-[var(--color-text-primary)]">{children}</dd>
    </div>
  );
}

const BOOL_CAPS: Array<[string, string]> = [
  ["tools", "工具调用"],
  ["vision", "图片输入"],
  ["pdf", "PDF 输入"],
  ["parallel_tool_calls", "并行工具"],
  ["streaming", "流式输出"],
];

/** 思考开关线协议形态的中文说明（ADR-002：只读展示，不做手选下拉）。 */
const THINKING_FORMAT_LABEL: Record<string, string> = {
  deepseek: "deepseek（thinking.type）",
  qwen: "qwen（enable_thinking）",
  qwen_chat_template: "qwen_chat_template（chat_template_kwargs）",
  unsupported: "unsupported（不下发开关）",
};

export function ModelDetailPanel({ record, providerRow, onClose }: ModelDetailPanelProps) {
  const [rawOpen, setRawOpen] = useState(false);

  useEffect(() => {
    if (!record) return;
    setRawOpen(false);
  }, [record]);

  if (!record) return null;
  const caps = record.capabilities ?? null;
  const entry = record.entry;
  const prices = entry.prices ?? [];

  return (
    <Modal
      isOpen={record != null}
      onClose={onClose}
      title={
        <span className="flex min-w-0 items-center gap-2">
          <span className="shrink-0 rounded bg-[var(--color-accent-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-accent)]">
            {modelKindLabel(record.kind)}
          </span>
          <span className="truncate text-sm font-bold text-[var(--color-text-primary)]">{record.displayName}</span>
          {/* 平台内置模型不暴露来源信息：id 含上游来源前缀，仅自定义模型展示 */}
          {record.source !== "builtin" && (
            <Tooltip content={record.id} variant="multiline" side="top" wrapperClassName="block min-w-0">
              <span className="truncate font-mono text-11 font-normal text-[var(--color-text-tertiary)]">
                {record.id}
              </span>
            </Tooltip>
          )}
        </span>
      }
      size="lg"
      hideFooter
    >
      <div className="space-y-5">
        {/* 请求三要素 */}
        <section>
          <div className="mb-2 flex items-center gap-1.5 text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">
            <Info size={11} className="text-[var(--color-accent)]" /> 请求配置
          </div>
          <dl>
            <Field label="服务商">
              <span className="font-medium">{providerRow?.displayName ?? record.providerName}</span>
              <span className="ml-1.5 text-11 text-[var(--color-text-tertiary)]">{record.providerName}</span>
            </Field>
            <Field label="Base URL">
              {providerRow?.baseUrl ? (
                <span className="break-all font-mono text-11">{providerRow.baseUrl}</span>
              ) : (
                <span className="text-[var(--color-text-tertiary)]">未设置</span>
              )}
              <span className="ml-1.5 text-11 text-[var(--color-text-quaternary)]">继承自服务商</span>
            </Field>
            <Field label="Key 来源">
              {providerRow?.hasKey ? (
                <span className="font-medium text-[var(--color-success)]">服务商密钥</span>
              ) : (
                <span className="text-[var(--color-warning)]">未配置</span>
              )}
            </Field>
            <Field label="来源">
              <span className="rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 font-mono text-11">manual</span>
              <span className="ml-1.5 text-11 text-[var(--color-text-quaternary)]">本地维护（P1 起支持同步目录 sourced）</span>
            </Field>
          </dl>
        </section>

        {/* 能力全量 */}
        <section>
          <div className="mb-2 text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">能力</div>
          <dl>
            <Field label="布尔能力">
              <div className="flex flex-wrap gap-1.5">
                {BOOL_CAPS.map(([key, label]) => {
                  const on = Boolean((caps as unknown as Record<string, unknown> | null)?.[key]);
                  return (
                    <Tooltip key={key} content={`${label}：${on ? "支持" : "不支持"}`} side="top">
                      <span
                        className={`rounded px-1.5 py-0.5 text-11 font-medium ${
                          on
                            ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                            : "bg-[var(--color-bg-hover)] text-[var(--color-text-quaternary)]"
                        }`}
                      >
                        {label}
                      </span>
                    </Tooltip>
                  );
                })}
              </div>
            </Field>
            {(() => {
              const cw = fmtNum(entry.context_window ?? caps?.context_window_input ?? null);
              const out = fmtNum(entry.output_tokens ?? caps?.context_window_output ?? null);
              return (cw || out) ? (
                <Field label="窗口">
                  {[cw && `输入 ${cw}`, out && `输出 ${out}`].filter(Boolean).join(" · ")}
                </Field>
              ) : null;
            })()}
            {caps?.max_tool_rounds != null && <Field label="最大工具回合">{caps.max_tool_rounds}</Field>}
            {caps?.reasoning_efforts && Object.keys(caps.reasoning_efforts).length > 0 && (
              <Field label="思考档位">{Object.entries(caps.reasoning_efforts).map(([k, v]) => (k === v ? k : `${k}→${v}`)).join("、")}</Field>
            )}
            <Field label="思考开关协议">
              {caps?.thinking_format ? (
                <>
                  <span className="font-mono text-11">{THINKING_FORMAT_LABEL[caps.thinking_format] ?? caps.thinking_format}</span>
                  <span className="ml-1.5 text-11 text-[var(--color-text-tertiary)]">
                    点击模型行「测试」自动探测 · 可在模型配置 JSON 手写覆盖
                  </span>
                </>
              ) : (
                <span className="text-[var(--color-text-tertiary)]">
                  缺省按 DeepSeek 形态（thinking.type）；点击模型行「测试」可自动探测
                </span>
              )}
            </Field>
            {(record.taskAbilities?.length ?? 0) > 0 ? (
              <Field label="创作任务">
                <div className="flex flex-wrap gap-1.5">
                  {(record.taskAbilities ?? []).map((t) => (
                    <span key={t} className="rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-11 font-medium text-[var(--color-text-secondary)]">
                      {t}
                    </span>
                  ))}
                </div>
              </Field>
            ) : null}
          </dl>
        </section>

        {/* 价格表 */}
        {prices.length > 0 && (
          <section>
            <div className="mb-2 flex items-center gap-1.5 text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">
              <Coins size={11} className="text-[var(--color-accent)]" /> 价格（{prices.length} 档）
            </div>
            <div className="flex flex-wrap gap-1.5">
              {prices.map((p, i) => (
                <PriceBadge key={i} price={p} />
              ))}
            </div>
          </section>
        )}

        {/* 采样参数 */}
        {caps?.sampling && Object.values(caps.sampling).some((v) => v != null) && (
          <section>
            <div className="mb-2 text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">采样参数</div>
            <div className="flex gap-1.5">
              {caps.sampling.temperature != null && <span className="rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 font-mono text-11">T={caps.sampling.temperature}</span>}
              {caps.sampling.top_p != null && <span className="rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 font-mono text-11">top_p={caps.sampling.top_p}</span>}
              {caps.sampling.top_k != null && <span className="rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 font-mono text-11">top_k={caps.sampling.top_k}</span>}
            </div>
          </section>
        )}

        {/* 测试区（P0 占位） */}
        <section>
          <div className="mb-2 text-11 font-bold uppercase tracking-wider text-[var(--color-text-tertiary)]">连通性测试</div>
          {/* UX 报告缺陷⑩：「P1 开放」为陈旧描述——模型级测试已上线，如实说明入口 */}
          <div className="dropzone px-3 py-3 text-11 text-[var(--color-text-quaternary)]">
            模型级测试已开放：点击模型行操作列「测试」即可验证连通性（延迟 / 响应模型 / Key 来源）；
            组级操作（更新 Key / 刷新目录）在服务商分组行。
          </div>
        </section>

        {/* raw 快照 */}
        {entry.raw != null && (
          <section>
            <button
              type="button"
              onClick={() => setRawOpen((v) => !v)}
              aria-expanded={rawOpen}
              className="flex cursor-pointer items-center gap-1.5 text-11 font-semibold tracking-wide text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
            >
              <Hash size={11} /> 原始数据 (raw)
            </button>
            {rawOpen && (
              <pre className="mt-2 max-h-64 overflow-auto surface-row font-mono text-11 leading-relaxed text-[var(--color-text-secondary)] custom-scrollbar">
                {stringifyRaw(entry.raw)}
              </pre>
            )}
          </section>
        )}
      </div>
    </Modal>
  );
}
