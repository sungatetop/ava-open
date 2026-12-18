import { useEffect, useState } from "react";
import { AlertCircle, Loader2 } from "lucide-react";
import { modelsApi } from "../../api/models";
import { useModelCatalogStore } from "../../store/modelCatalogStore";
import { useToastStore } from "../../store/toastStore";
import type { CatalogCandidateDTO } from "../../types/models";

/** 首屏内联「连接模型」步骤（UX 报告 P0-4）：把原本深埋在设置页的
 *  供应商 + 密钥 + 默认模型三步收敛为一次表单提交，不跳转设置页。
 *  消费点： OnboardingModal 末步、ChatView 输入区上方引导条。 */

const inputCls =
  "w-full field px-3 py-2 text-sm font-medium text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)] placeholder:text-[var(--color-text-tertiary)]";
const labelCls = "mb-1.5 block text-xs font-semibold text-[var(--color-text-primary)]";

interface ProviderOption {
  name: string;
  displayName: string;
  baseUrl: string;
}

/** 目录发现失败 → 按后端结构化 code 分级文案（与 AddModelModal 同一策略）。 */
function catalogErrorText(err: unknown): string {
  const code = (err as { code?: string } | null)?.code;
  const msg = err instanceof Error ? err.message : String(err);
  switch (code) {
    case "auth_failed":
      return "API Key 无效或无权限，请检查密钥后重试。";
    case "unreachable":
      return "无法连接该服务地址，请检查请求地址是否可达。";
    case "protocol_mismatch":
      return "该接口未返回标准模型列表（API 格式可能不匹配），可手动输入模型 ID。";
    case "discovery_unsupported":
      return "该 API 格式暂不支持自动发现，请手动输入模型 ID。";
    default:
      return msg;
  }
}

const isValidHttpUrl = (v: string) => /^https?:\/\/\S+$/i.test(v.trim());
const keyHasWhitespace = (v: string) => /\s/.test(v.trim());

/** 多模态 / 专用变体命名的模型 ID 特征（VL、Vision、Audio 等）。
 *  这类模型虽然 kind=chat，但作为「首个对话模型」并非首选：它们的对话能力
 *  通常是副产物，且显存/计费更高，实测默认选中会让用户配到一个不合适的模型。 */
const SPECIALIZED_HINT = /(^|[-_/.])(vl|vision|audio|omni|realtime|ocr|guard|embedding|rerank)/i;

export interface ConnectModelStepProps {
  /** 配置并设为默认成功后回调（调用方负责关闭入口 / 建首个会话 / 聚焦输入框）。 */
  onDone?: () => void;
  /** 「稍后配置」：用户选择暂不连接（入口保留为引导条）。 */
  onLater?: () => void;
}

export function ConnectModelStep({ onDone, onLater }: ConnectModelStepProps) {
  const addToast = useToastStore((s) => s.addToast);
  const [options, setOptions] = useState<ProviderOption[]>([]);
  const [protocols, setProtocols] = useState<string[]>([]);
  const [loadingOptions, setLoadingOptions] = useState(true);
  const [providerName, setProviderName] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [protocol, setProtocol] = useState("openai");
  const [candidates, setCandidates] = useState<CatalogCandidateDTO[]>([]);
  const [modelId, setModelId] = useState("");
  const [hint, setHint] = useState<string | null>(null);
  const [fetching, setFetching] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  // 服务商选项唯一来源：GET /v1/providers（预置行 + 用户自建行；custom 占位行单独处理）。
  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const res = await modelsApi.listProviderRows();
        if (!alive) return;
        const opts = (res.providers ?? [])
          .filter((p) => p.name !== "custom")
          .map((p) => ({ name: p.name, displayName: p.display_name || p.name, baseUrl: p.base_url }));
        setOptions(opts);
        setProtocols(res.supported_protocols ?? []);
        setProviderName((cur) => cur || opts[0]?.name || "custom");
      } catch (err) {
        if (!alive) return;
        // 行清单拉取失败时退化为「自定义」，仍可完成首启配置。
        setHint(catalogErrorText(err));
        setProviderName((cur) => cur || "custom");
      } finally {
        if (alive) setLoadingOptions(false);
      }
    })();
    return () => {
      alive = false;
    };
  }, []);

  const isCustom = providerName === "custom";
  // 下拉只展示可用于对话的候选：目录常同时返回向量/重排/语音模型，混在一起
  // 容易误选（提交时固定 kind=chat）。无 chat 候选时退回全量，保留手动能力。
  // 组内按「未添加优先 → 通用模型优先」排序，保证下拉首项就是合理的默认值。
  const chatCandidates = candidates
    .filter((c) => c.kind === "chat")
    .sort(
      (a, b) =>
        Number(a.added) - Number(b.added) ||
        Number(SPECIALIZED_HINT.test(a.model_id)) - Number(SPECIALIZED_HINT.test(b.model_id)),
    );
  const selectable = chatCandidates.length > 0 ? chatCandidates : candidates;
  const canSubmit =
    Boolean(providerName) && Boolean(modelId.trim()) && (!isCustom || isValidHttpUrl(baseUrl));

  const fetchModels = async () => {
    if (!providerName) return;
    if (isCustom && !isValidHttpUrl(baseUrl)) {
      setHint("请求地址需以 http:// 或 https:// 开头。");
      return;
    }
    if (keyHasWhitespace(apiKey)) {
      setHint("API Key 含空白字符，请重新复制粘贴。");
      return;
    }
    setFetching(true);
    setHint(null);
    try {
      const res = await modelsApi.catalog({
        provider_name: providerName,
        api_key: apiKey.trim() || undefined,
        base_url: isCustom ? baseUrl.trim() : undefined,
        protocol: isCustom ? protocol : undefined,
      });
      const list = res.models ?? [];
      setCandidates(list);
      // 默认选中与下拉排序同一口径（见 selectable）：未添加的通用对话模型优先，
      // 避免目录把视觉/音频变体排在前时默认配错模型。
      const bestChat = list
        .filter((c) => c.kind === "chat")
        .sort(
          (a, b) =>
            Number(a.added) - Number(b.added) ||
            Number(SPECIALIZED_HINT.test(a.model_id)) - Number(SPECIALIZED_HINT.test(b.model_id)),
        )[0];
      const pick = bestChat ?? list[0];
      setModelId(pick?.model_id ?? "");
      if (list.length === 0) {
        setHint(res.message || "该端点未返回任何模型，可直接手动填写模型 ID。");
      }
    } catch (err) {
      setCandidates([]);
      setModelId("");
      setHint(catalogErrorText(err));
    } finally {
      setFetching(false);
    }
  };

  const submit = async () => {
    if (!canSubmit || submitting) return;
    setSubmitting(true);
    setHint(null);
    try {
      const created = (await modelsApi.createModel({
        provider_name: providerName,
        model_id: modelId.trim(),
        base_url: isCustom ? baseUrl.trim() : null,
        protocol: isCustom ? protocol : null,
        api_key: apiKey.trim() || undefined,
        kind: "chat",
      })) as { id?: string } | null;
      const target = created?.id ?? `${providerName}:${modelId.trim()}`;
      // 「选择即设默认」：对话场景写入口唯一（后端 model_policy 单源）。
      await modelsApi.setDefault(target);
      await useModelCatalogStore.getState().refresh();
      addToast("success", "模型已就绪", `${target} 已设为默认对话模型，可以直接开始对话。`);
      onDone?.();
    } catch (err) {
      setHint(String(err instanceof Error ? err.message : err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm leading-relaxed text-[var(--color-text-secondary)]">
        连接一个对话模型即可开始。密钥只保存在本机，不会上传。
      </p>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <div>
          <label className={labelCls} htmlFor="connect-model-provider">
            服务商
          </label>
          <select
            id="connect-model-provider"
            value={providerName}
            onChange={(e) => {
              setProviderName(e.target.value);
              setCandidates([]);
              setModelId("");
              setHint(null);
            }}
            disabled={loadingOptions}
            className={inputCls}
          >
            {loadingOptions && <option value="">加载中…</option>}
            {options.map((p) => (
              <option key={p.name} value={p.name}>
                {p.displayName}
              </option>
            ))}
            <option value="custom">自定义（OpenAI 兼容接口）</option>
          </select>
        </div>
        <div>
          <label className={labelCls} htmlFor="connect-model-key">
            API Key
          </label>
          <input
            id="connect-model-key"
            type="password"
            value={apiKey}
            onChange={(e) => setApiKey(e.target.value)}
            placeholder="sk-..."
            autoComplete="off"
            className={inputCls}
          />
        </div>
      </div>
      {isCustom && (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div>
            <label className={labelCls} htmlFor="connect-model-baseurl">
              请求地址
            </label>
            <input
              id="connect-model-baseurl"
              value={baseUrl}
              onChange={(e) => setBaseUrl(e.target.value)}
              placeholder="完整 URL，如 http://127.0.0.1/v1"
              className={inputCls}
            />
          </div>
          <div>
            <label className={labelCls} htmlFor="connect-model-protocol">
              API 格式
            </label>
            <select
              id="connect-model-protocol"
              value={protocol}
              onChange={(e) => setProtocol(e.target.value)}
              className={inputCls}
            >
              {(protocols.length > 0 ? protocols : ["openai"]).map((p) => (
                <option key={p} value={p}>
                  {p}
                </option>
              ))}
            </select>
          </div>
        </div>
      )}
      <div>
        <label className={labelCls} htmlFor="connect-model-id">
          对话模型
        </label>
        <div className="flex items-center gap-2">
          {selectable.length > 0 ? (
            <select
              id="connect-model-id"
              value={modelId}
              onChange={(e) => setModelId(e.target.value)}
              className={inputCls}
            >
              {selectable.map((c) => (
                <option key={c.model_id} value={c.model_id}>
                  {c.display_name || c.model_id}
                  {c.added ? "（已添加）" : ""}
                </option>
              ))}
            </select>
          ) : (
            <input
              id="connect-model-id"
              value={modelId}
              onChange={(e) => setModelId(e.target.value)}
              placeholder="如 Qwen3.8-27B，或先点「获取模型列表」"
              className={inputCls}
            />
          )}
          <button
            type="button"
            onClick={() => void fetchModels()}
            disabled={fetching || loadingOptions || !providerName}
            className="shrink-0 rounded-md border border-[var(--color-border-default)] px-3 py-2 text-sm font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)] disabled:cursor-not-allowed disabled:opacity-50"
          >
            {fetching ? "获取中…" : "获取模型列表"}
          </button>
        </div>
      </div>
      {hint && (
        <div className="flex items-start gap-2 text-xs leading-relaxed text-[var(--color-text-secondary)]">
          <AlertCircle size={14} className="mt-0.5 shrink-0" style={{ color: "var(--color-warning)" }} />
          <span className="min-w-0 flex-1">{hint}</span>
        </div>
      )}
      <div className="flex items-center justify-end gap-2">
        {onLater && (
          <button
            type="button"
            onClick={onLater}
            className="rounded-md px-3 py-2 text-sm font-medium text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text-primary)]"
          >
            稍后配置
          </button>
        )}
        <button
          type="button"
          onClick={() => void submit()}
          disabled={!canSubmit || submitting}
          className="flex items-center gap-2 rounded-md bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-50"
        >
          {submitting && <Loader2 size={14} className="animate-spin" />}
          {submitting ? "连接中…" : "完成配置"}
        </button>
      </div>
    </div>
  );
}
