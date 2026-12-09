// 添加模型弹窗（impl-plan §2.8 P1-g-1 / P1-g-2）：顶部「模型 | 服务商」双 Tab。
// 「模型」Tab = 「自定义模型」入口 + 服务商网格 → 继承分支表单（不出现 base_url /
// protocol——留空继承服务商行）；「自定义模型」= 自包含表单（protocol / base_url 显式
// 落模型覆盖字段，归属 custom 占位行）；「服务商」Tab = custom 行维护（builtin 只读）。
// 目录候选来自 POST /v1/models/catalog（只列不写，added 禁选）——「获取模型」即测试
// 连接 + 拉取列表（合一）；候选区支持勾选批量导入（默认只勾未添加模型，搜索/全选，
// 对齐 dsh web ModelListEditor）；「模型 ID」手动输入保留为兜底，提交 = 单条 POST /v1/models，
// 单条成功后自动发一次模型级连通性测试（失败仅提示，不阻塞添加）。
import { useEffect, useMemo, useState } from "react";
import { AlertTriangle, ChevronDown, ExternalLink, Loader2, Plus, Trash2 } from "lucide-react";
import { Modal } from "../../common/Modal";
import { Tooltip } from "../../common/Tooltip";
import { CandidatePicker } from "./CandidatePicker";
import { modelsApi } from "../../../api/models";
import type { CatalogCandidateDTO, ModelCapsDTO } from "../../../types/models";
import { useToastStore } from "../../../store/toastStore";
import { getProviderLogo } from "../../../utils/provider";

/** 「获取 API 密钥」外链（已知厂商控制台；custom 行不展示）。 */
const KEY_HELP_URLS: Record<string, string> = {
  openai: "https://platform.openai.com/api-keys",
  dashscope: "https://bailian.console.aliyun.com/?apiKey=1#/api-key",
  deepseek: "https://platform.deepseek.com/api_keys",
  moonshot: "https://platform.moonshot.cn/console/api-keys",
  zhipu: "https://open.bigmodel.cn/usercenter/apikeys",
  minimax: "https://platform.minimaxi.com/user-center/basic-information/interface-key",
};

const INPUT_PRESETS = ["128k", "256k", "512k", "1M"] as const;
const OUTPUT_PRESETS = ["4k", "16k", "32k", "128k"] as const;
const EFFORT_LEVELS = ["off", "low", "medium", "high", "xhigh", "max"] as const;

function presetToTokens(v: string): number {
  const n = Number(String(v).replace(/[kKmM]/g, ""));
  if (/m$/i.test(v)) return n * 1_000_000;
  if (/k$/i.test(v)) return n * 1024;
  return n;
}

/** 高级配置共用子表单（P1-g-1 / P1-g-2 同款）：窗口快捷档位 + 工具轮数 + 视觉 + 思考 + 采样。 */
function AdvancedSection(props: {
  open: boolean;
  onToggle: () => void;
  winIn: number | null;
  winOut: number | null;
  maxToolRounds: number | null;
  vision: boolean;
  thinking: string;
  temperature: number | null;
  topP: number | null;
  onChange: (patch: {
    winIn?: number | null;
    winOut?: number | null;
    maxToolRounds?: number | null;
    vision?: boolean;
    thinking?: string;
    temperature?: number | null;
    topP?: number | null;
  }) => void;
}) {
  if (!props.open) {
    return (
      <button
        type="button"
        onClick={props.onToggle}
        className="flex cursor-pointer items-center gap-1 text-xs font-semibold text-[var(--color-text-tertiary)] transition-colors hover:text-[var(--color-text-primary)]"
      >
        <ChevronDown size={13} className="-rotate-90" /> 高级配置
      </button>
    );
  }
  return (
    <div className="space-y-3 surface-inset-row">
      <button
        type="button"
        onClick={props.onToggle}
        className="flex cursor-pointer items-center gap-1 text-xs font-semibold text-[var(--color-text-secondary)]"
      >
        <ChevronDown size={13} /> 高级配置
      </button>
      <div className="grid grid-cols-2 gap-3">
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">上下文输入窗口</label>
          <div className="mb-1 flex gap-1">
            {INPUT_PRESETS.map((p) => (
              <button key={p} type="button" onClick={() => props.onChange({ winIn: presetToTokens(p) })}
                className="rounded border border-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]">
                {p}
              </button>
            ))}
          </div>
          <input type="number" value={props.winIn ?? ""} onChange={(e) => props.onChange({ winIn: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">上下文输出窗口</label>
          <div className="mb-1 flex gap-1">
            {OUTPUT_PRESETS.map((p) => (
              <button key={p} type="button" onClick={() => props.onChange({ winOut: presetToTokens(p) })}
                className="rounded border border-[var(--color-border-subtle)] px-1.5 py-0.5 text-11 font-semibold text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--color-bg-hover)]">
                {p}
              </button>
            ))}
          </div>
          <input type="number" value={props.winOut ?? ""} onChange={(e) => props.onChange({ winOut: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
      </div>
      <div className="grid grid-cols-3 items-end gap-3">
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">工具调用轮数</label>
          <input type="number" min={1} value={props.maxToolRounds ?? ""} onChange={(e) => props.onChange({ maxToolRounds: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="默认 500" className={inputCls} />
        </div>
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">思考强度</label>
          <select value={props.thinking} onChange={(e) => props.onChange({ thinking: e.target.value })} className={inputCls}>
            <option value="default">跟随默认</option>
            {EFFORT_LEVELS.map((lv) => (
              <option key={lv} value={lv}>{lv}</option>
            ))}
          </select>
        </div>
        <label className="flex h-9 cursor-pointer items-center gap-2 text-xs font-medium text-[var(--color-text-secondary)]">
          <input type="checkbox" checked={props.vision} onChange={(e) => props.onChange({ vision: e.target.checked })} className="h-3.5 w-3.5 accent-[var(--color-accent)]" />
          支持图片输入
        </label>
      </div>
      <div className="grid grid-cols-2 gap-3">
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">Temperature</label>
          <input type="number" min={0} max={2} step="0.01" value={props.temperature ?? ""} onChange={(e) => props.onChange({ temperature: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
        <div>
          <label className="mb-1 block text-11 font-semibold text-[var(--color-text-tertiary)]">Top P</label>
          <input type="number" min={0} max={1} step="0.01" value={props.topP ?? ""} onChange={(e) => props.onChange({ topP: e.target.value === "" ? null : Number(e.target.value) })}
            placeholder="留空默认" className={inputCls} />
        </div>
      </div>
    </div>
  );
}

const inputCls =
  "w-full field px-3 py-2 text-sm font-medium text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)] placeholder:text-[var(--color-text-tertiary)]";
const labelCls = "mb-1.5 block text-xs font-semibold text-[var(--color-text-primary)]";

interface ProviderRowView {
  name: string;
  display_name: string;
  base_url: string;
  protocol?: string | null;
  builtin: boolean;
}

/** 高级字段 → capabilities 对象（全部留空则 undefined = 交给后端按 kind 推导）。 */
function buildAdvancedCaps(a: {
  winIn: number | null;
  winOut: number | null;
  maxToolRounds: number | null;
  vision: boolean;
  thinking: string;
  temperature: number | null;
  topP: number | null;
}): ModelCapsDTO | undefined {
  const caps: ModelCapsDTO = {};
  if (a.winIn != null) caps.context_window_input = a.winIn;
  if (a.winOut != null) caps.context_window_output = a.winOut;
  if (a.maxToolRounds != null) caps.max_tool_rounds = a.maxToolRounds;
  if (a.vision) caps.vision = true;
  if (a.thinking !== "default") caps.reasoning_effort = a.thinking as ModelCapsDTO["reasoning_effort"];
  const sampling: ModelCapsDTO["sampling"] = {};
  if (a.temperature != null) sampling.temperature = a.temperature;
  if (a.topP != null) sampling.top_p = a.topP;
  if (Object.keys(sampling).length > 0) caps.sampling = sampling;
  return Object.keys(caps).length > 0 ? caps : undefined;
}

type AdvancedState = {
  winIn: number | null;
  winOut: number | null;
  maxToolRounds: number | null;
  vision: boolean;
  thinking: string;
  temperature: number | null;
  topP: number | null;
};
const EMPTY_ADVANCED: AdvancedState = { winIn: null, winOut: null, maxToolRounds: null, vision: false, thinking: "default", temperature: null, topP: null };

/** 目录发现失败 → 按 code 分级文案（后端结构化错误码；对齐 dsh discovery 语义）。 */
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

/** 请求地址前置校验（P1-6）：必须 http(s):// 开头且无空白。 */
const isValidHttpUrl = (v: string) => /^https?:\/\/\S+$/i.test(v.trim());
/** 密钥前置校验（P1-6）：不得包含空白字符（复制粘贴常见错误）。 */
const keyHasWhitespace = (v: string) => /\s/.test(v.trim());

export function AddModelModal({ isOpen, onClose, onSaved }: { isOpen: boolean; onClose: () => void; onSaved: () => void }) {
  const { addToast } = useToastStore();
  const [tab, setTab] = useState<"model" | "provider">("model");
  // 模型 Tab 内部视图：picker（入口+网格）→ form（继承分支）/ custom（自包含分支）。
  const [view, setView] = useState<"picker" | "form" | "custom">("picker");
  const [rows, setRows] = useState<ProviderRowView[]>([]);
  const [protocols, setProtocols] = useState<string[]>([]);
  const [loadingRows, setLoadingRows] = useState(false);
  // 服务商清单加载失败原因（UX 评审 P1-5）：失败不再静默清空，渲染错误卡 + 重试。
  const [rowsError, setRowsError] = useState<string | null>(null);

  // 继承分支表单。
  const [providerName, setProviderName] = useState("");
  const [modelId, setModelId] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [candidates, setCandidates] = useState<CatalogCandidateDTO[]>([]);
  const [catalogHint, setCatalogHint] = useState<string | null>(null);
  const [loadingCatalog, setLoadingCatalog] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [importing, setImporting] = useState(false);
  const [advanced, setAdvanced] = useState<AdvancedState>(EMPTY_ADVANCED);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  // 自包含分支表单（custom 占位行）。
  const [customProtocol, setCustomProtocol] = useState("openai");
  const [customBaseUrl, setCustomBaseUrl] = useState("");
  // 自定义模型分支目录候选（表单当前 base_url/协议/Key 显式探测）。
  const [customCandidates, setCustomCandidates] = useState<CatalogCandidateDTO[]>([]);
  const [customHint, setCustomHint] = useState<string | null>(null);
  const [customLoading, setCustomLoading] = useState(false);
  const [customSelected, setCustomSelected] = useState<Set<string>>(new Set());
  const [customImporting, setCustomImporting] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  // 服务商 Tab：custom 行新增表单。
  const [npName, setNpName] = useState("");
  const [npDisplay, setNpDisplay] = useState("");
  const [npBaseUrl, setNpBaseUrl] = useState("");
  const [npProtocol, setNpProtocol] = useState("openai");
  const [npError, setNpError] = useState<string | null>(null);
  const [rowError, setRowError] = useState<Record<string, string>>({});

  const loadRows = async () => {
    setLoadingRows(true);
    setRowsError(null);
    try {
      const res = await modelsApi.listProviderRows();
      setRows(res.providers ?? []);
      setProtocols(res.supported_protocols ?? []);
    } catch (err) {
      // 失败保留旧列表（UX 评审 P1-5）：不静默 setRows([]) 抹掉已有配置视图。
      setRowsError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingRows(false);
    }
  };

  useEffect(() => {
    if (!isOpen) return;
    setTab("model");
    setView("picker");
    setProviderName("");
    setModelId("");
    setDisplayName("");
    setApiKey("");
    setCandidates([]);
    setCatalogHint(null);
    setSelected(new Set());
    setAdvanced(EMPTY_ADVANCED);
    setAdvancedOpen(false);
    setCustomProtocol("openai");
    setCustomBaseUrl("");
    setCustomCandidates([]);
    setCustomHint(null);
    setCustomSelected(new Set());
    setNpName("");
    setNpDisplay("");
    setNpBaseUrl("");
    setNpProtocol("openai");
    setNpError(null);
    setRowError({});
    void loadRows();
  }, [isOpen]);

  const helpUrl = providerName && providerName !== "custom" ? KEY_HELP_URLS[providerName] : undefined;

  /** 目录候选（「获取模型」= 测试连接 + 拉取列表合一）：优先用表单密钥，缺省交给
   *  后端组键；失败按错误 code 分级行内提示；成功默认只勾选未添加模型（已添加禁选）。 */
  const fetchCatalog = async (pName: string, key: string) => {
    if (!pName) return;
    setLoadingCatalog(true);
    setCatalogHint(null);
    try {
      const res = await modelsApi.catalog({ provider_name: pName, api_key: key || undefined });
      const models = res.models ?? [];
      setCandidates(models);
      setSelected(new Set(models.filter((c) => !c.added).map((c) => c.model_id)));
      if (res.code === "empty" || models.length === 0) {
        setCatalogHint(res.message || "该端点未返回任何模型，可检查 Key 权限或手动输入模型 ID。");
      }
    } catch (err) {
      setCandidates([]);
      setSelected(new Set());
      setCatalogHint(catalogErrorText(err));
    } finally {
      setLoadingCatalog(false);
    }
  };

  const openProviderForm = (name: string) => {
    setProviderName(name);
    setModelId("");
    setDisplayName("");
    setApiKey("");
    setCandidates([]);
    setCatalogHint(null);
    setSelected(new Set());
    setAdvanced(EMPTY_ADVANCED);
    setView("form");
    // 已有组键时直接尝试目录（后端回退组键；无密钥 400 → 行内提示引导填 Key）。
    void fetchCatalog(name, "");
  };

  const submitModel = async (body: Parameters<typeof modelsApi.createModel>[0]) => {
    setSubmitting(true);
    try {
      const created = (await modelsApi.createModel(body)) as { id?: string };
      addToast("success", "模型已添加", `${body.provider_name}:${body.model_id} 已加入模型目录。`);
      // 添加成功后自动测试一次（失败仅提示，不阻塞添加）。
      if (created?.id) {
        try {
          const t = await modelsApi.testModel(created.id);
          if (t.ok) {
            addToast("success", "连通性测试通过", `延迟 ${(t.latency_ms ?? 0)}ms · 生效协议 ${t.effective?.protocol ?? "-"}`);
          } else {
            addToast("warning", "连通性测试失败", t.error || "模型暂不可用，可稍后在列表中重试。");
          }
        } catch (err) {
          addToast("warning", "连通性测试失败", String(err instanceof Error ? err.message : err));
        }
      }
      onSaved();
      onClose();
    } catch (err) {
      addToast("error", "添加失败", String(err instanceof Error ? err.message : err));
    } finally {
      setSubmitting(false);
    }
  };

  const submitInherit = () => {
    if (!providerName || !modelId.trim() || !apiKey.trim()) return;
    const caps = buildAdvancedCaps(advanced);
    void submitModel({
      provider_name: providerName,
      model_id: modelId.trim(),
      display_name: displayName.trim() || undefined,
      api_key: apiKey.trim(),
      kind: candidates.find((c) => c.model_id === modelId.trim())?.kind,
      capabilities: caps,
    });
  };

  const submitCustom = () => {
    if (!modelId.trim() || !customBaseUrl.trim() || !apiKey.trim()) return;
    const caps = buildAdvancedCaps(advanced);
    void submitModel({
      provider_name: "custom",
      model_id: modelId.trim(),
      display_name: displayName.trim() || undefined,
      base_url: customBaseUrl.trim(),
      protocol: customProtocol,
      api_key: apiKey.trim(),
      kind: customCandidates.find((c) => c.model_id === modelId.trim())?.kind,
      capabilities: caps,
    });
  };

  /** 批量导入勾选候选：逐条并发创建；目录发现已验证连接可用，不再逐条自动测试。 */
  const importCandidates = async (
    picks: CatalogCandidateDTO[],
    buildBody: (c: CatalogCandidateDTO) => Parameters<typeof modelsApi.createModel>[0],
    refresh: () => Promise<void>,
    setBusy: (v: boolean) => void,
  ) => {
    if (picks.length === 0) {
      addToast("warning", "请先勾选要导入的模型", "在候选列表勾选后再点击导入。");
      return;
    }
    setBusy(true);
    try {
      const results = await Promise.allSettled(picks.map((c) => modelsApi.createModel(buildBody(c))));
      const failed = results.filter((r) => r.status === "rejected");
      const okCount = picks.length - failed.length;
      if (okCount > 0) {
        addToast("success", "批量导入完成", `已添加 ${okCount} 个模型${failed.length > 0 ? `，${failed.length} 个失败` : ""}。`);
        onSaved();
      } else {
        const reason = (failed[0] as PromiseRejectedResult | undefined)?.reason;
        addToast("error", "导入失败", reason instanceof Error ? reason.message : String(reason ?? "未知错误"));
      }
      await refresh();
    } finally {
      setBusy(false);
    }
  };

  /** 继承分支：批量导入勾选候选（Key 留空则继承服务商组键）。 */
  const importSelected = () =>
    importCandidates(
      candidates.filter((c) => selected.has(c.model_id) && !c.added),
      (c) => ({
        provider_name: providerName,
        model_id: c.model_id,
        display_name: c.display_name || undefined,
        api_key: apiKey.trim() || undefined,
        kind: c.kind,
      }),
      () => fetchCatalog(providerName, apiKey),
      setImporting,
    );

  /** 自定义分支：按表单当前 base_url/协议/Key 显式探测（后端不落盘）。 */
  const fetchCustomCatalog = async () => {
    if (!customBaseUrl.trim()) return;
    if (!isValidHttpUrl(customBaseUrl)) {
      setCustomHint("请求地址需以 http:// 或 https:// 开头。");
      return;
    }
    setCustomLoading(true);
    setCustomHint(null);
    try {
      const res = await modelsApi.catalog({
        provider_name: "custom",
        base_url: customBaseUrl.trim(),
        protocol: customProtocol,
        api_key: apiKey.trim() || undefined,
      });
      const models = res.models ?? [];
      setCustomCandidates(models);
      setCustomSelected(new Set(models.filter((c) => !c.added).map((c) => c.model_id)));
      if (res.code === "empty" || models.length === 0) {
        setCustomHint(res.message || "该端点未返回任何模型，可检查 Key 权限或手动输入模型 ID。");
      }
    } catch (err) {
      setCustomCandidates([]);
      setCustomSelected(new Set());
      setCustomHint(catalogErrorText(err));
    } finally {
      setCustomLoading(false);
    }
  };

  /** 自定义分支：批量导入勾选候选（base_url/协议显式落模型覆盖字段）。 */
  const importCustomSelected = () =>
    importCandidates(
      customCandidates.filter((c) => customSelected.has(c.model_id) && !c.added),
      (c) => ({
        provider_name: "custom",
        model_id: c.model_id,
        display_name: c.display_name || undefined,
        base_url: customBaseUrl.trim(),
        protocol: customProtocol,
        api_key: apiKey.trim() || undefined,
        kind: c.kind,
      }),
      fetchCustomCatalog,
      setCustomImporting,
    );

  const submitProviderRow = async () => {
    setNpError(null);
    if (!npName.trim()) return;
    try {
      await modelsApi.createProviderRow({
        name: npName.trim(),
        display_name: npDisplay.trim() || undefined,
        base_url: npBaseUrl.trim() || undefined,
        protocol: npProtocol,
      });
      addToast("success", "服务商已创建", `供应商行 ${npName.trim()} 已添加。`);
      setNpName("");
      setNpDisplay("");
      setNpBaseUrl("");
      await loadRows();
      onSaved();
    } catch (err) {
      setNpError(String(err instanceof Error ? err.message : err));
    }
  };

  const deleteRow = async (name: string) => {
    setRowError((s) => ({ ...s, [name]: "" }));
    try {
      await modelsApi.deleteProviderRow(name);
      addToast("success", "已删除", `供应商行 ${name} 已删除。`);
      await loadRows();
      onSaved();
    } catch (err) {
      setRowError((s) => ({ ...s, [name]: String(err instanceof Error ? err.message : err) }));
    }
  };

  // 表单前置校验（P1-6）：URL 必须 http(s)://；Key 不得含空白字符。
  const apiKeyInvalid = apiKey.trim() !== "" && keyHasWhitespace(apiKey);
  const customUrlInvalid = customBaseUrl.trim() !== "" && !isValidHttpUrl(customBaseUrl);
  const npUrlInvalid = npBaseUrl.trim() !== "" && !isValidHttpUrl(npBaseUrl);
  const canSubmitInherit = Boolean(providerName && modelId.trim() && apiKey.trim()) && !apiKeyInvalid;
  const canSubmitCustom =
    Boolean(modelId.trim() && customBaseUrl.trim() && apiKey.trim()) && !apiKeyInvalid && !customUrlInvalid;
  const selectedCount = candidates.filter((c) => selected.has(c.model_id) && !c.added).length;
  const customSelectedCount = customCandidates.filter((c) => customSelected.has(c.model_id) && !c.added).length;
  const providerGrid = useMemo(() => rows.filter((r) => r.name !== "custom"), [rows]);

  // 提交按钮禁用时的缺失项说明（UX 评审 P2-2）：灰置不能只是不可点——
  // 常驻一行 11px 灰字告知还差什么，补全后即可提交。
  const inheritMissing: string[] = [];
  if (!providerName) inheritMissing.push("服务商");
  if (!modelId.trim()) inheritMissing.push("模型 ID");
  if (!apiKey.trim()) inheritMissing.push("API Key");
  if (apiKeyInvalid) inheritMissing.push("API Key 格式（不得含空白）");
  const customMissing: string[] = [];
  if (!modelId.trim()) customMissing.push("模型 ID");
  if (!customBaseUrl.trim()) customMissing.push("请求地址");
  if (!apiKey.trim()) customMissing.push("API Key");
  if (apiKeyInvalid) customMissing.push("API Key 格式（不得含空白）");
  if (customUrlInvalid) customMissing.push("请求地址格式（须以 http(s):// 开头）");

  return (
    <Modal isOpen={isOpen} onClose={onClose} title="添加模型" size="lg" hideFooter>
      <div className="space-y-4">
        {/* 双 Tab：「模型 | 服务商」 */}
        <div className="flex items-center gap-1 rounded-md border border-[var(--color-border-default)] p-0.5 text-xs font-semibold">
          {(["model", "provider"] as const).map((t) => (
            <button key={t} type="button" onClick={() => setTab(t)}
              className={`cursor-pointer rounded px-3 py-1.5 transition-colors ${
                tab === t ? "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]" : "text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]"
              }`}>
              {t === "model" ? "模型" : "服务商"}
            </button>
          ))}
        </div>

        {tab === "model" && view === "picker" && (
          <div className="space-y-3">
            {/* 「自定义模型」入口行 */}
            <button type="button" onClick={() => { setView("custom"); setModelId(""); setDisplayName(""); setApiKey(""); setAdvanced(EMPTY_ADVANCED); setCustomHint("填写请求地址与密钥后，点击目录候选的「刷新」获取可导入的模型列表。"); }}
              className="flex w-full cursor-pointer items-center gap-3 rounded-lg border border-dashed border-[var(--color-border-default)] px-4 py-3 text-left transition-colors hover:bg-[var(--color-bg-hover)]">
              <span className="flex h-8 w-8 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"><Plus size={16} /></span>
              <span className="min-w-0">
                <span className="block text-sm font-semibold text-[var(--color-text-primary)]">自定义模型</span>
                <span className="block text-11 text-[var(--color-text-tertiary)]">指定 API 格式与请求地址，接入任意 OpenAI 兼容 / 原生接口</span>
              </span>
            </button>
            {/* 服务商网格 */}
            <div>
              <div className="mb-2 text-xs font-semibold text-[var(--color-text-secondary)]">通过服务商添加</div>
              {loadingRows ? (
                <div className="flex items-center gap-2 py-6 text-xs text-[var(--color-text-tertiary)]"><Loader2 size={14} className="animate-spin" /> 加载服务商…</div>
              ) : rowsError ? (
                /* 列表加载失败错误卡（UX 评审 P1-5）：原因 + 重试，不静默空网格。 */
                <div className="flex items-center gap-2 py-4 text-xs">
                  <AlertTriangle size={14} className="shrink-0 text-[var(--color-warning)]" />
                  <span className="min-w-0 flex-1 break-words text-[var(--color-text-secondary)]">服务商列表加载失败：{rowsError}</span>
                  <button type="button" onClick={() => void loadRows()}
                    className="shrink-0 cursor-pointer rounded-md border border-[var(--color-border-default)] px-2 py-1 text-11 font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]">重试</button>
                </div>
              ) : (
                <div className="grid max-h-72 grid-cols-3 gap-2 overflow-y-auto custom-scrollbar">
                  {providerGrid.map((r) => {
                    const logo = getProviderLogo(r.name);
                    return (
                      <button key={r.name} type="button" onClick={() => openProviderForm(r.name)}
                        className="flex cursor-pointer items-center gap-2 rounded-lg border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-3 py-2.5 text-left transition-colors hover:bg-[var(--color-bg-hover)]">
                        {logo ? (
                          <img src={logo} alt={r.name} className="h-5 w-5 shrink-0 object-contain" />
                        ) : (
                          <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded bg-[var(--color-bg-hover)] text-11 font-bold text-[var(--color-text-tertiary)]">{r.name.slice(0, 2).toUpperCase()}</span>
                        )}
                        <span className="min-w-0">
                          <span className="block truncate text-xs font-semibold text-[var(--color-text-primary)]">{r.display_name}</span>
                          <span className="block text-11 text-[var(--color-text-tertiary)]">{r.builtin && r.name !== "custom" ? "预置" : "自定义"}{r.protocol ? ` · ${r.protocol}` : ""}</span>
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        )}

        {tab === "model" && view === "form" && (
          <div className="space-y-3">
            <button type="button" onClick={() => setView("picker")} className="cursor-pointer text-xs font-semibold text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]">← 选择其他服务商</button>
            <div className="grid grid-cols-2 gap-3">
              <div>
                <label className={labelCls}>服务商</label>
                <select value={providerName} onChange={(e) => openProviderForm(e.target.value)} className={inputCls}>
                  {providerGrid.map((r) => (
                    <option key={r.name} value={r.name}>{r.display_name}</option>
                  ))}
                </select>
              </div>
              <div>
                <label className={labelCls}>模型展示名称（可选）</label>
                <input value={displayName} onChange={(e) => setDisplayName(e.target.value)} placeholder="缺省 = Model ID" maxLength={64} className={inputCls} />
              </div>
            </div>
            <div>
              <label className={labelCls}>API 密钥</label>
              <input type="password" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder="sk-..." className={inputCls} autoComplete="off" />
              {apiKeyInvalid && <div className="mt-1 text-11 text-[var(--color-error)]">API 密钥包含空白字符，请检查是否复制了多余内容。</div>}
              {helpUrl && (
                <a href={helpUrl} target="_blank" rel="noreferrer" className="mt-1 inline-flex items-center gap-1 text-11 font-semibold text-[var(--color-accent)] hover:underline">
                  <ExternalLink size={11} /> 获取 API 密钥
                </a>
              )}
              {/* 目录候选：获取模型 = 测试连接 + 拉取列表（合一）；勾选批量导入。 */}
              <CandidatePicker
                candidates={candidates}
                selected={selected}
                onSelectionChange={setSelected}
                onRefresh={() => void fetchCatalog(providerName, apiKey)}
                loading={loadingCatalog}
                hint={catalogHint}
              />
              <div className="mt-2 flex items-center justify-between gap-2">
                <span className="min-w-0 text-11 text-[var(--color-text-quaternary)]">勾选候选批量导入，已添加的不可重复添加。</span>
                <button type="button" onClick={() => void importSelected()}
                  disabled={importing || !candidates.some((c) => selected.has(c.model_id) && !c.added)}
                  className="inline-flex shrink-0 items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-40">
                  {importing ? <Loader2 size={12} className="animate-spin" /> : <Plus size={12} />} 添加所选（{selectedCount}）
                </button>
              </div>
            </div>
            <div>
              <label className={labelCls}>模型 ID（手动输入）</label>
              <input value={modelId} onChange={(e) => setModelId(e.target.value)} placeholder="目录外的模型可直接输入，如 qwen-max" className={inputCls} />
            </div>
            <AdvancedSection open={advancedOpen} onToggle={() => setAdvancedOpen((v) => !v)} {...advanced}
              onChange={(patch) => setAdvanced((a) => ({ ...a, ...patch }))} />
            <div className="flex items-center justify-end gap-2 border-t border-[var(--color-border-subtle)] pt-3">
              <button type="button" onClick={onClose} className="rounded-md border border-[var(--color-border-default)] px-4 py-2 text-sm font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]">取消</button>
              <button type="button" onClick={submitInherit} disabled={!canSubmitInherit || submitting}
                className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-40">
                {submitting ? <Loader2 size={13} className="animate-spin" /> : null} 添加模型
              </button>
            </div>
            {inheritMissing.length > 0 ? (
              <div className="text-11 text-[var(--color-text-quaternary)]">还差：{inheritMissing.join("、")}——补全后「添加模型」才可提交。</div>
            ) : null}
            <div className="text-11 text-[var(--color-text-quaternary)]">获取模型目录即连通性验证（批量导入不逐条测试）；手动添加的模型保存后自动测试。base_url 与 API 格式继承服务商行默认。</div>
          </div>
        )}

        {tab === "model" && view === "custom" && (
          <div className="space-y-3">
            <button type="button" onClick={() => setView("picker")} className="cursor-pointer text-xs font-semibold text-[var(--color-text-tertiary)] hover:text-[var(--color-text-primary)]">← 返回</button>
            <div className="grid grid-cols-2 gap-3">
              <div>
                <label className={labelCls}>API 格式</label>
                <select value={customProtocol} onChange={(e) => setCustomProtocol(e.target.value)} className={inputCls}>
                  {(protocols.length > 0 ? protocols : ["openai"]).map((p) => (
                    <option key={p} value={p}>{p}</option>
                  ))}
                </select>
              </div>
              <div>
                <label className={labelCls}>模型展示名称（可选）</label>
                <input value={displayName} onChange={(e) => setDisplayName(e.target.value)} placeholder="缺省 = Model ID" maxLength={64} className={inputCls} />
              </div>
            </div>
            <div>
              <label className={labelCls}>自定义请求地址</label>
              <input value={customBaseUrl} onChange={(e) => setCustomBaseUrl(e.target.value)} placeholder="完整 URL，如 http://127.0.0.1/v1" className={inputCls} />
              {customUrlInvalid && <div className="mt-1 text-11 text-[var(--color-error)]">请求地址需以 http:// 或 https:// 开头。</div>}
            </div>
            <div>
              <label className={labelCls}>API 密钥</label>
              <input type="password" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder="sk-..." className={inputCls} autoComplete="off" />
              {apiKeyInvalid && <div className="mt-1 text-11 text-[var(--color-error)]">API 密钥包含空白字符，请检查是否复制了多余内容。</div>}
              {/* 目录候选：获取模型 = 测试连接 + 拉取列表（合一）；勾选批量导入。 */}
              <CandidatePicker
                candidates={customCandidates}
                selected={customSelected}
                onSelectionChange={setCustomSelected}
                onRefresh={() => void fetchCustomCatalog()}
                loading={customLoading}
                hint={customHint}
              />
              <div className="mt-2 flex items-center justify-between gap-2">
                <span className="min-w-0 text-11 text-[var(--color-text-quaternary)]">勾选候选批量导入，已添加的不可重复添加。</span>
                <button type="button" onClick={() => void importCustomSelected()}
                  disabled={customImporting || !customCandidates.some((c) => customSelected.has(c.model_id) && !c.added)}
                  className="inline-flex shrink-0 items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-40">
                  {customImporting ? <Loader2 size={12} className="animate-spin" /> : <Plus size={12} />} 添加所选（{customSelectedCount}）
                </button>
              </div>
            </div>
            <div>
              <label className={labelCls}>模型 ID（手动输入）</label>
              <input value={modelId} onChange={(e) => setModelId(e.target.value)} placeholder="目录外的模型可直接输入" className={inputCls} />
            </div>
            <AdvancedSection open={advancedOpen} onToggle={() => setAdvancedOpen((v) => !v)} {...advanced}
              onChange={(patch) => setAdvanced((a) => ({ ...a, ...patch }))} />
            <div className="flex items-center justify-end gap-2 border-t border-[var(--color-border-subtle)] pt-3">
              <button type="button" onClick={onClose} className="rounded-md border border-[var(--color-border-default)] px-4 py-2 text-sm font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]">取消</button>
              <button type="button" onClick={submitCustom} disabled={!canSubmitCustom || submitting}
                className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-4 py-2 text-sm font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-40">
                {submitting ? <Loader2 size={13} className="animate-spin" /> : null} 添加模型
              </button>
            </div>
            {customMissing.length > 0 ? (
              <div className="text-11 text-[var(--color-text-quaternary)]">还差：{customMissing.join("、")}——补全后「添加模型」才可提交。</div>
            ) : null}
            <div className="text-11 text-[var(--color-text-quaternary)]">自定义模型归属「custom」服务商；API 格式与请求地址保存为模型级覆盖。</div>
          </div>
        )}

        {tab === "provider" && (
          <div className="space-y-3">
            {/* custom 行清单（builtin 只读展示） */}
            <div className="max-h-52 space-y-1 overflow-y-auto custom-scrollbar">
              {rowsError ? (
                <div className="flex items-center gap-2 px-1 py-2 text-11">
                  <span className="min-w-0 flex-1 break-words text-[var(--color-error)]">服务商清单加载失败：{rowsError}</span>
                  <button type="button" onClick={() => void loadRows()}
                    className="shrink-0 cursor-pointer rounded-md border border-[var(--color-border-default)] px-2 py-1 font-semibold text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-hover)]">重试</button>
                </div>
              ) : null}
              {rows.map((r) => (
                <div key={r.name} className="flex items-center gap-2 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-3 py-2">
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-xs font-semibold text-[var(--color-text-primary)]">{r.display_name}</span>
                    <span className="block truncate font-mono text-11 text-[var(--color-text-tertiary)]">{r.base_url || "未设置请求地址"}{r.protocol ? ` · ${r.protocol}` : ""}</span>
                  </span>
                  <span className={`shrink-0 rounded px-1.5 py-0.5 text-11 font-semibold ${r.builtin && r.name !== "custom" ? "bg-[var(--color-bg-hover)] text-[var(--color-text-tertiary)]" : "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"}`}>
                    {r.builtin && r.name !== "custom" ? "预置（只读）" : "自定义"}
                  </span>
                  {!r.builtin && (
                    <Tooltip content="删除服务商行" side="top">
                      <button type="button" aria-label="删除服务商行" onClick={() => void deleteRow(r.name)}
                        className="shrink-0 rounded-md p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-error)]">
                        <Trash2 size={13} />
                      </button>
                    </Tooltip>
                  )}
                </div>
              ))}
              {rowError && Object.entries(rowError).filter(([, v]) => v).map(([k, v]) => (
                <div key={k} className="text-11 text-[var(--color-error)]">{k}: {v}</div>
              ))}
            </div>
            {/* 新增 custom 行 */}
            <div className="space-y-2.5 surface-inset-row surface-border-default">
              <div className="text-xs font-semibold text-[var(--color-text-secondary)]">新增自定义服务商</div>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label className={labelCls}>名称（唯一，创建后不可改）</label>
                  <input value={npName} onChange={(e) => setNpName(e.target.value)} placeholder="如 my-gateway" className={inputCls} />
                </div>
                <div>
                  <label className={labelCls}>显示名（可选）</label>
                  <input value={npDisplay} onChange={(e) => setNpDisplay(e.target.value)} placeholder="缺省 = 名称" className={inputCls} />
                </div>
              </div>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label className={labelCls}>默认请求地址</label>
                  <input value={npBaseUrl} onChange={(e) => setNpBaseUrl(e.target.value)} placeholder="https://..." className={inputCls} />
                  {npUrlInvalid && <div className="mt-1 text-11 text-[var(--color-error)]">请求地址需以 http:// 或 https:// 开头。</div>}
                </div>
                <div>
                  <label className={labelCls}>默认 API 格式</label>
                  <select value={npProtocol} onChange={(e) => setNpProtocol(e.target.value)} className={inputCls}>
                    {(protocols.length > 0 ? protocols : ["openai"]).map((p) => (
                      <option key={p} value={p}>{p}</option>
                    ))}
                  </select>
                </div>
              </div>
              {npError && <div className="text-11 text-[var(--color-error)]">{npError}</div>}
              <div className="flex justify-end">
                <button type="button" onClick={() => void submitProviderRow()} disabled={!npName.trim() || npUrlInvalid}
                  className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3.5 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] hover:bg-[var(--color-accent-hover)] disabled:cursor-not-allowed disabled:opacity-40">
                  <Plus size={12} /> 创建服务商
                </button>
              </div>
            </div>
            <div className="text-11 text-[var(--color-text-quaternary)]">
              预置服务商由系统维护（{rows.filter((r) => r.builtin && r.name !== "custom").length} 个预置），仅用于快速接入、不产生内置模型；custom 行仅可在组内无模型时删除。
            </div>
          </div>
        )}
      </div>
    </Modal>
  );
}
