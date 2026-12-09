import { useCallback, useEffect, useRef, useState } from "react";
import { Volume2, Loader2, Cloud, Check, Play } from "lucide-react";
import { ttsApi } from "../../../api/tts";
import { useToastStore } from "../../../store/toastStore";
import { apiErrorMessage } from "../../../api/client";
import type { TtsSettings, TtsVoiceOption } from "../../../types/tts";

/** 模型选项（CosyVoice 系列；v3-flash 为默认推荐）。 */
const MODEL_OPTIONS: { id: string; label: string }[] = [
  { id: "cosyvoice-v3-flash", label: "cosyvoice-v3-flash（推荐，低延迟）" },
  { id: "cosyvoice-v2", label: "cosyvoice-v2" },
];

/** 音色选项（CosyVoice 代表性中文音色，试听即时合成）。 */
const VOICE_OPTIONS: TtsVoiceOption[] = [
  { id: "longanyang", label: "昂扬 · 男声（沉稳磁性）" },
  { id: "longxiaochun_v2", label: "小春 · 女声（温柔亲切）" },
  { id: "longanhuan_v3", label: "欢欢 · 男声（欢快明朗）" },
  { id: "longshange_v3", label: "山歌 · 女声（方言可塑）" },
];

/** 试听文案。 */
const AUDITION_TEXT = "你好，我是 Ava，很高兴为你朗读这段话。";

/** 语速展示（×1.00 形态）。 */
function formatSpeed(speed: number): string {
  return `×${speed.toFixed(2)}`;
}

/** 语音合成设置页（design docs/ava-audio/design/ava-tts-design.md §3.4）。 */
export function TtsSettings() {
  const { addToast } = useToastStore();
  const [settings, setSettings] = useState<TtsSettings | null>(null);
  const [loading, setLoading] = useState(true);
  const [auditioning, setAuditioning] = useState(false);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const objectUrlRef = useRef<string>("");
  const mountedRef = useRef(true);

  /** patch 更新：服务端返回更新后的完整分节。 */
  const patch = useCallback(
    async (part: Partial<TtsSettings>) => {
      try {
        const updated = await ttsApi.saveSettings(part);
        if (mountedRef.current) setSettings(updated);
      } catch (err) {
        addToast("error", "保存设置失败", apiErrorMessage(err));
      }
    },
    [addToast],
  );

  useEffect(() => {
    mountedRef.current = true;
    (async () => {
      try {
        const s = await ttsApi.getSettings();
        if (mountedRef.current) setSettings(s);
      } catch (err) {
        console.error("[tts] 加载设置失败:", err);
      } finally {
        if (mountedRef.current) setLoading(false);
      }
    })();
    return () => {
      mountedRef.current = false;
      if (objectUrlRef.current) URL.revokeObjectURL(objectUrlRef.current);
    };
  }, []);

  /** 试听：按当前音色/语速即时合成并播放。 */
  const handleAudition = async () => {
    if (!settings || auditioning) return;
    setAuditioning(true);
    try {
      const blob = await ttsApi.synthesize(AUDITION_TEXT, settings.voice, settings.speed);
      if (!mountedRef.current) return;
      if (objectUrlRef.current) URL.revokeObjectURL(objectUrlRef.current);
      const url = URL.createObjectURL(blob);
      objectUrlRef.current = url;
      if (!audioRef.current) audioRef.current = new Audio();
      audioRef.current.src = url;
      await audioRef.current.play();
    } catch (err) {
      addToast("error", "试听失败", apiErrorMessage(err));
    } finally {
      if (mountedRef.current) setAuditioning(false);
    }
  };

  if (loading || !settings) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="animate-spin text-[var(--color-accent)]" size={28} />
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col">
      {/* Header */}
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] bg-[var(--color-bg-settings)] px-6 py-4">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">语音合成</h2>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              把回复文本合成为语音（朗读/播报/配音），音频在边车侧合成落盘，密钥不出 ava-server。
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
                  <Volume2 size={16} />
                </div>
                <div>
                  <div className="mb-1 text-sm font-semibold text-[var(--color-text-primary)]">
                    {settings.enabled ? "已启用" : "未启用"}
                  </div>
                  <p className="text-xs text-[var(--color-text-tertiary)]">
                    {settings.enabled
                      ? `当前引擎：云端 DashScope · ${settings.model}`
                      : "开启后对话中可用 speak 工具合成语音。"}
                  </p>
                </div>
              </div>
              <button
                onClick={() => patch({ enabled: !settings.enabled })}
                aria-label="启用语音合成"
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

          {/* 引擎与模型（关闭时置灰） */}
          <section
            className={`surface-panel surface-border-default p-5 ${
              settings.enabled ? "" : "opacity-50 pointer-events-none"
            }`}
          >
            <h4 className="mb-4 text-base font-semibold text-[var(--color-text-primary)]">合成引擎</h4>
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <div className="surface-inset-row p-4">
                <div className="flex items-center gap-3">
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                    <Cloud size={15} />
                  </div>
                  <div>
                    <div className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
                      云端 DashScope
                      <Check size={14} className="text-[var(--color-accent)]" />
                    </div>
                    <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
                      CosyVoice 云线，复用供应商密钥（本地引擎为二期）。
                    </p>
                  </div>
                </div>
              </div>
              <label className="block">
                <span className="mb-1.5 block text-xs font-medium text-[var(--color-text-secondary)]">合成模型</span>
                <select
                  value={settings.model}
                  onChange={(e) => patch({ model: e.target.value })}
                  className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                >
                  {MODEL_OPTIONS.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          </section>

          {/* 音色与语速 */}
          <section
            className={`surface-panel surface-border-default p-5 ${
              settings.enabled ? "" : "opacity-50 pointer-events-none"
            }`}
          >
            <h4 className="mb-4 text-base font-semibold text-[var(--color-text-primary)]">音色与语速</h4>
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
              <div>
                <div className="mb-1.5 flex items-center justify-between">
                  <span className="text-xs font-medium text-[var(--color-text-secondary)]">默认音色</span>
                  <button
                    onClick={() => void handleAudition()}
                    disabled={auditioning}
                    className="flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-medium text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)] disabled:opacity-50"
                  >
                    {auditioning ? <Loader2 size={13} className="animate-spin" /> : <Play size={13} />}
                    试听
                  </button>
                </div>
                <select
                  value={settings.voice}
                  onChange={(e) => patch({ voice: e.target.value })}
                  className="h-9 w-full field px-2.5 text-sm text-[var(--color-text-primary)] outline-none focus:border-[var(--color-border-focus)]"
                >
                  {VOICE_OPTIONS.map((v) => (
                    <option key={v.id} value={v.id}>
                      {v.label}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <div className="mb-1.5 flex items-center justify-between">
                  <span className="text-xs font-medium text-[var(--color-text-secondary)]">语速</span>
                  <span className="text-xs text-[var(--color-text-tertiary)]">{formatSpeed(settings.speed)}</span>
                </div>
                <input
                  type="range"
                  min={0.5}
                  max={2}
                  step={0.05}
                  value={settings.speed}
                  onChange={(e) => setSettings({ ...settings, speed: Number(e.target.value) })}
                  onPointerUp={() => patch({ speed: settings.speed })}
                  onKeyUp={() => patch({ speed: settings.speed })}
                  className="h-9 w-full accent-[var(--color-accent)]"
                />
                <div className="mt-1 flex justify-between text-10 text-[var(--color-text-tertiary)]">
                  <span>×0.50</span>
                  <span>×2.00</span>
                </div>
              </div>
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
