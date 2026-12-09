import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Mic, Cloud, HardDrive, AudioLines, Loader2, Download, Trash2, Check, RefreshCw, Volume2 } from "lucide-react";
import { sttApi } from "../../../api/stt";
import { useToastStore } from "../../../store/toastStore";
import { useModelCatalogStore } from "../../../store/modelCatalogStore";
import type { SttSettings, SttMode, SttCapability, SttModelInfo } from "../../../types/stt";

/** 供应商下拉最小字段（来自 catalog store 的线格式 providers）。 */
interface ProviderOption {
  name: string;
  has_key: boolean;
}

/** 模式卡片元信息。 */
const MODE_CARDS: { id: SttMode; icon: typeof Cloud; title: string; desc: string }[] = [
  { id: "provider", icon: Cloud, title: "供应商接口", desc: "调用云端 ASR（默认），识别质量最佳" },
  { id: "local", icon: HardDrive, title: "本地模型（SenseVoice）", desc: "纯离线推理，音频不出本机" },
];

/** 能力档位卡片元信息（麦克风入口行为分派）。 */
const CAPABILITY_CARDS: { id: SttCapability; icon: typeof Mic; title: string; desc: string }[] = [
  { id: "transcribe", icon: Mic, title: "听写", desc: "说完一段点击结束，整段文本插入光标处" },
  { id: "realtime", icon: AudioLines, title: "实时对话", desc: "流式识别、边说边出字，句末文本实时上屏" },
];

/** 生成 0.5s 静音 WAV（16kHz 单声道 PCM16），供「测试连通」按钮。 */
function makeSilentWav(): Blob {
  const sampleRate = 16000;
  const samples = new Float32Array(sampleRate / 2); // 0.5s 静音
  const buffer = new ArrayBuffer(44 + samples.length * 2);
  const view = new DataView(buffer);
  const writeString = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i += 1) view.setUint8(offset + i, text.charCodeAt(i));
  };
  writeString(0, "RIFF");
  view.setUint32(4, 36 + samples.length * 2, true);
  writeString(8, "WAVE");
  writeString(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  writeString(36, "data");
  view.setUint32(40, samples.length * 2, true);
  return new Blob([buffer], { type: "audio/wav" });
}

/** 字节数展示（MB）。 */
function formatBytes(n: number): string {
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** 模型总体积 = 组成文件之和（SenseVoice 权重 + 词表 + VAD 三文件）。 */
function modelBytes(m: SttModelInfo): number {
  return m.files.reduce((sum, f) => sum + f.bytes, 0);
}

/** 语音输入设置页（design docs/ava-audio/design/ava-stt-design.md §6.4）。 */
export function SttSettings() {
  const { addToast } = useToastStore();
  const [settings, setSettings] = useState<SttSettings | null>(null);
  // 供应商列表订阅 catalog store 单源（不再自拉 GET /v1/models）。
  const catalogProviders = useModelCatalogStore((s) => s.providers);
  const ensureCatalog = useModelCatalogStore((s) => s.ensured);
  const providers = useMemo<ProviderOption[]>(
    () => catalogProviders.map((p) => ({ name: p.name, has_key: Boolean(p.has_key) })),
    [catalogProviders],
  );
  const [models, setModels] = useState<SttModelInfo[]>([]);
  /** 上一轮各模型的下载中状态（用于检测 downloading → 终态迁移并提示结果）。 */
  const prevDownloadingRef = useRef<Record<string, boolean>>({});
  const [loading, setLoading] = useState(true);
  const [testing, setTesting] = useState(false);
  const [actingId, setActingId] = useState<string>("");
  const mountedRef = useRef(true);

  /** patch 更新：乐观更新本地 state，失败回读。 */
  const patch = useCallback(
    async (part: Partial<SttSettings>) => {
      try {
        const updated = await sttApi.saveSettings(part);
        if (mountedRef.current) setSettings(updated);
      } catch (err) {
        addToast("error", "保存设置失败", String(err));
      }
    },
    [addToast],
  );

  const loadModels = useCallback(async () => {
    try {
      const res = await sttApi.listModels();
      if (mountedRef.current) {
        // 下载终态提示：downloading → 非 downloading 迁移时，按结果 toast。
        // 下载源由系统自动降级（官方源 → 镜像），成功/失败原因在此告知用户。
        for (const m of res.models) {
          const wasDownloading = prevDownloadingRef.current[m.id];
          prevDownloadingRef.current[m.id] = m.status.state === "downloading";
          if (!wasDownloading || m.status.state === "downloading") continue;
          if (m.status.state === "installed" && m.status.verified) {
            addToast("success", "模型下载完成", `${m.id} 已可离线使用。`);
          } else if (m.last_error) {
            addToast("error", "模型下载失败", m.last_error);
          }
          // 取消下载（无失败原因）不提示。
        }
        setModels(res.models);
      }
      return res.models;
    } catch (err) {
      console.error("[stt] 加载模型列表失败:", err);
      return [];
    }
  }, [addToast]);

  useEffect(() => {
    mountedRef.current = true;
    void ensureCatalog();
    (async () => {
      try {
        const s = await sttApi.getSettings();
        if (!mountedRef.current) return;
        setSettings(s);
      } catch (err) {
        console.error("[stt] 加载设置失败:", err);
      } finally {
        if (mountedRef.current) setLoading(false);
      }
      await loadModels();
    })();
    return () => {
      mountedRef.current = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 下载进行中轮询进度（1s），全部结束后停止。
  const downloading = models.some((m) => m.status.state === "downloading");
  useEffect(() => {
    if (!downloading) return;
    const timer = window.setInterval(() => void loadModels(), 1000);
    return () => window.clearInterval(timer);
  }, [downloading, loadModels]);

  const handleTest = async () => {
    if (!settings) return;
    setTesting(true);
    try {
      await sttApi.transcribe(makeSilentWav());
      addToast("success", "连接正常", "供应商转写接口可用。");
    } catch (err) {
      addToast("error", "测试失败", String(err));
    } finally {
      if (mountedRef.current) setTesting(false);
    }
  };

  const handleDownload = async (id: string) => {
    setActingId(id);
    try {
      await sttApi.downloadModel(id);
      await loadModels();
    } catch (err) {
      addToast("error", "启动下载失败", String(err));
    } finally {
      if (mountedRef.current) setActingId("");
    }
  };

  const handleDelete = async (id: string) => {
    setActingId(id);
    try {
      await sttApi.deleteModel(id);
      await loadModels();
    } catch (err) {
      addToast("error", "删除失败", String(err));
    } finally {
      if (mountedRef.current) setActingId("");
    }
  };

  if (loading || !settings) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="animate-spin text-[var(--color-accent)]" size={28} />
      </div>
    );
  }

  const modeSummary =
    settings.mode === "provider"
      ? `供应商 · ${settings.provider.model || "未配置模型"}`
      : `本地 · ${settings.local.model_id}`;

  return (
    <div className="flex h-full flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">语音输入</h2>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              麦克风听写与实时对话：音频仅在内存中转写，密钥不出 ava-server。
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {/* 总开关 */}
          <section className="surface-panel surface-border-default">
            <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
              <div className="flex items-center gap-3">
                <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                  <Mic size={16} />
                </div>
                <div>
                  <div className="mb-1 text-sm font-semibold text-[var(--color-text-primary)]">
                    {settings.enabled ? "已启用" : "未启用"}
                  </div>
                  <p className="text-xs text-[var(--color-text-tertiary)]">
                    {settings.enabled ? `当前模式：${modeSummary}` : "开启后输入框显示麦克风入口。"}
                  </p>
                </div>
              </div>
              <button
                onClick={() => patch({ enabled: !settings.enabled })}
                aria-label="启用语音识别"
                className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors ${
                  settings.enabled
                    ? "bg-[var(--color-accent)]"
                    : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
                }`}
                aria-pressed={settings.enabled}
              >
                <span
                  className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                    settings.enabled ? "translate-x-6" : "translate-x-1"
                  }`}
                />
              </button>
            </div>
          </section>

          {/* 模式选择（关闭时置灰） */}
          <section
            className={`surface-panel surface-border-default p-5 ${
              settings.enabled ? "" : "opacity-50 pointer-events-none"
            }`}
          >
            <h4 className="mb-4 text-base font-semibold text-[var(--color-text-primary)]">识别方式</h4>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              {MODE_CARDS.map((card) => {
                const active = settings.mode === card.id;
                return (
                  <button
                    key={card.id}
                    onClick={() => patch({ mode: card.id })}
                    className={`flex items-start gap-3 rounded-md border p-4 text-left transition-colors ${
                      active
                        ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                        : "border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] hover:bg-[var(--color-accent-subtle)]"
                    }`}
                  >
                    <div
                      className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-md ${
                        active
                          ? "bg-[var(--color-accent)] text-white"
                          : "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                      }`}
                    >
                      <card.icon size={15} />
                    </div>
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
                        {card.title}
                        {active && <Check size={14} className="text-[var(--color-accent)]" />}
                      </div>
                      <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{card.desc}</p>
                    </div>
                  </button>
                );
              })}
            </div>
          </section>

          {/* 供应商分节 */}
          <section
            className={`surface-panel surface-border-default p-5 ${
              settings.enabled && settings.mode === "provider" ? "" : "opacity-50 pointer-events-none"
            }`}
          >
            <div className="mb-4 flex items-center justify-between border-b border-[var(--color-border-subtle)] pb-3">
              <h4 className="text-base font-semibold text-[var(--color-text-primary)]">供应商转写</h4>
              <button
                onClick={() => void handleTest()}
                disabled={testing}
                className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-medium text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-50"
              >
                {testing ? <Loader2 size={13} className="animate-spin" /> : <Volume2 size={13} />}
                测试连通
              </button>
            </div>
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <label className="block">
                <span className="mb-1.5 block text-xs font-medium text-[var(--color-text-secondary)]">供应商</span>
                <select
                  value={settings.provider.provider}
                  onChange={(e) => patch({ provider: { ...settings.provider, provider: e.target.value } })}
                  className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                >
                  {providers.length === 0 && <option value={settings.provider.provider}>{settings.provider.provider}</option>}
                  {providers.map((p) => (
                    <option key={p.name} value={p.name}>
                      {p.name}
                      {p.has_key ? "" : "（未配 Key）"}
                    </option>
                  ))}
                </select>
              </label>
              <label className="block">
                <span className="mb-1.5 block text-xs font-medium text-[var(--color-text-secondary)]">模型名</span>
                <input
                  value={settings.provider.model}
                  onChange={(e) => setSettings({ ...settings, provider: { ...settings.provider, model: e.target.value } })}
                  onBlur={(e) => patch({ provider: { ...settings.provider, model: e.target.value.trim() } })}
                  placeholder="qwen3-asr-flash"
                  className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                />
              </label>
              <label className="block">
                <span className="mb-1.5 block text-xs font-medium text-[var(--color-text-secondary)]">语言（auto = 自动检测）</span>
                <input
                  value={settings.provider.language}
                  onChange={(e) => setSettings({ ...settings, provider: { ...settings.provider, language: e.target.value } })}
                  onBlur={(e) => patch({ provider: { ...settings.provider, language: e.target.value.trim() || "auto" } })}
                  placeholder="auto"
                  className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                />
              </label>
              <label className="block">
                <span className="mb-1.5 block text-xs font-medium text-[var(--color-text-secondary)]">热词（可选）</span>
                <input
                  value={settings.provider.hotwords}
                  onChange={(e) => setSettings({ ...settings, provider: { ...settings.provider, hotwords: e.target.value } })}
                  onBlur={(e) => patch({ provider: { ...settings.provider, hotwords: e.target.value } })}
                  placeholder="产品名、术语等偏置词"
                  className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                />
              </label>
            </div>
          </section>

          {/* 本地模型分节 */}
          <section
            className={`surface-panel surface-border-default p-5 ${
              settings.enabled && settings.mode === "local" ? "" : "opacity-50 pointer-events-none"
            }`}
          >
            <div className="mb-4 flex items-center justify-between border-b border-[var(--color-border-subtle)] pb-3">
              <h4 className="text-base font-semibold text-[var(--color-text-primary)]">本地模型</h4>
              <button
                onClick={() => void loadModels()}
                className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-medium text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)]"
              >
                <RefreshCw size={13} />
                刷新
              </button>
            </div>
            <div className="space-y-2">
              {models.map((m) => {
                const status = m.status;
                const downloadingNow = status.state === "downloading";
                const selected = settings.local.model_id === m.id;
                const pct =
                  downloadingNow && status.total_bytes
                    ? Math.min(100, Math.round((status.downloaded_bytes ?? 0) / status.total_bytes * 100))
                    : null;
                return (
                  <div
                    key={m.id}
                    className={`flex flex-col gap-2 rounded-md border p-3 md:flex-row md:items-center md:justify-between ${
                      selected
                        ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                        : "border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)]"
                    }`}
                  >
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="text-sm font-semibold text-[var(--color-text-primary)]">{m.id}</span>
                        {m.languages === "english" && (
                          <span className="rounded bg-[var(--color-bg-hover)] px-1.5 py-0.5 text-10 text-[var(--color-text-tertiary)]">EN</span>
                        )}
                        {m.kind === "sense_voice" && (
                          <span className="rounded bg-[var(--color-accent-subtle)] px-1.5 py-0.5 text-10 text-[var(--color-accent)]">中文推荐</span>
                        )}
                        {selected && <Check size={14} className="text-[var(--color-accent)]" />}
                      </div>
                      <p className="mt-0.5 truncate text-xs text-[var(--color-text-tertiary)]">
                        {m.description} · {formatBytes(modelBytes(m))}
                        {downloadingNow && pct !== null && ` · 下载中 ${pct}%`}
                        {status.state === "installed" &&
                          (status.verified ? " · 已安装" : " · 已安装（待校验）")}
                        {status.state === "not_installed" && m.last_error && (
                          <span className="text-[var(--color-danger)]"> · 下载失败：{m.last_error}</span>
                        )}
                      </p>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      {downloadingNow ? (
                        <>
                          <span className="h-1 w-24 overflow-hidden rounded-full bg-[var(--color-bg-hover)]">
                            <span
                              className="block h-full rounded-full bg-[var(--color-accent)] transition-all"
                              style={{ width: `${pct ?? 0}%` }}
                            />
                          </span>
                          <button
                            onClick={() => void sttApi.cancelDownload(m.id).then(loadModels)}
                            className="rounded-md border border-[var(--color-border-default)] px-2.5 py-1 text-xs text-[var(--color-text-secondary)] hover:text-[var(--color-text-primary)]"
                          >
                            取消
                          </button>
                        </>
                      ) : (
                        <>
                          <button
                            onClick={() => patch({ local: { ...settings.local, model_id: m.id } })}
                            disabled={selected}
                            className={`rounded-md border px-2.5 py-1 text-xs transition-colors ${
                              selected
                                ? "border-[var(--color-accent)] text-[var(--color-accent)]"
                                : "border-[var(--color-border-default)] text-[var(--color-text-secondary)] hover:bg-[var(--color-accent-subtle)] hover:text-[var(--color-accent)]"
                            }`}
                          >
                            {selected ? "当前模型" : "选用"}
                          </button>
                          {status.state === "installed" ? (
                            <button
                              onClick={() => void handleDelete(m.id)}
                              disabled={actingId === m.id}
                              className="flex items-center gap-1 rounded-md border border-[var(--color-border-default)] px-2.5 py-1 text-xs text-[var(--color-text-secondary)] hover:text-[var(--color-danger)] disabled:opacity-50"
                            >
                              {actingId === m.id ? <Loader2 size={12} className="animate-spin" /> : <Trash2 size={12} />}
                              删除
                            </button>
                          ) : (
                            <button
                              onClick={() => void handleDownload(m.id)}
                              disabled={actingId === m.id || downloading}
                              className="flex items-center gap-1 rounded-md border border-[var(--color-border-default)] px-2.5 py-1 text-xs text-[var(--color-text-secondary)] hover:text-[var(--color-accent)] disabled:opacity-50"
                            >
                              {actingId === m.id ? <Loader2 size={12} className="animate-spin" /> : <Download size={12} />}
                              下载
                            </button>
                          )}
                        </>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </section>

          {/* 麦克风入口（能力档位）+ 实时对话配置 */}
          <section
            className={`surface-panel surface-border-default p-5 ${
              settings.enabled ? "" : "opacity-50 pointer-events-none"
            }`}
          >
            <h4 className="mb-4 text-base font-semibold text-[var(--color-text-primary)]">麦克风入口</h4>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              {CAPABILITY_CARDS.map((card) => {
                const active = settings.capability === card.id;
                return (
                  <button
                    key={card.id}
                    onClick={() => patch({ capability: card.id })}
                    className={`flex items-start gap-3 rounded-md border p-4 text-left transition-colors ${
                      active
                        ? "border-[var(--color-accent)] bg-[var(--color-accent-subtle)]"
                        : "border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] hover:bg-[var(--color-accent-subtle)]"
                    }`}
                  >
                    <div
                      className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-md ${
                        active
                          ? "bg-[var(--color-accent)] text-white"
                          : "bg-[var(--color-accent-subtle)] text-[var(--color-accent)]"
                      }`}
                    >
                      <card.icon size={15} />
                    </div>
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
                        {card.title}
                        {active && <Check size={14} className="text-[var(--color-accent)]" />}
                      </div>
                      <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{card.desc}</p>
                    </div>
                  </button>
                );
              })}
            </div>

            {/* 实时会话开关（选实时对话时需要） */}
            <div className="mt-4 flex items-center justify-between border-t border-[var(--color-border-subtle)] pt-3">
              <div>
                <div className="text-sm font-medium text-[var(--color-text-primary)]">实时会话（流式识别）</div>
                <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
                  经 ava-server WS 桥连接供应商实时接口，密钥不出边车。
                </p>
              </div>
              <button
                onClick={() => patch({ realtime: { ...settings.realtime, enabled: !settings.realtime.enabled } })}
                aria-label="实时会话（流式识别）"
                className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors ${
                  settings.realtime.enabled
                    ? "bg-[var(--color-accent)]"
                    : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
                }`}
                aria-pressed={settings.realtime.enabled}
              >
                <span
                  className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                    settings.realtime.enabled ? "translate-x-6" : "translate-x-1"
                  }`}
                />
              </button>
            </div>

            {settings.realtime.enabled && (
              <div className="mt-3 grid grid-cols-1 gap-4 md:grid-cols-2">
                <label className="block">
                  <span className="mb-1.5 block text-xs font-medium text-[var(--color-text-secondary)]">供应商</span>
                  <select
                    value={settings.realtime.provider}
                    onChange={(e) => patch({ realtime: { ...settings.realtime, provider: e.target.value } })}
                    className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                  >
                    {providers.length === 0 && (
                      <option value={settings.realtime.provider}>{settings.realtime.provider}</option>
                    )}
                    {providers.map((p) => (
                      <option key={p.name} value={p.name}>
                        {p.name}
                        {p.has_key ? "" : "（未配 Key）"}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="block">
                  <span className="mb-1.5 block text-xs font-medium text-[var(--color-text-secondary)]">实时模型名</span>
                  <input
                    value={settings.realtime.model}
                    onChange={(e) => setSettings({ ...settings, realtime: { ...settings.realtime, model: e.target.value } })}
                    onBlur={(e) => patch({ realtime: { ...settings.realtime, model: e.target.value.trim() } })}
                    placeholder="qwen3-asr-flash-realtime"
                    className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                  />
                </label>
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
