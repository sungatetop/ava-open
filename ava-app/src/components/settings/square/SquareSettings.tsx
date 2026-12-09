import { useCallback, useEffect, useState } from "react";
import { Network, Save, Loader2, RefreshCw, Radio, User, Server, RefreshCcw, ChevronLeft, ChevronRight, Plus, Trash2, Lock } from "lucide-react";
import { useToastStore } from "../../../store/toastStore";
import { useAuthStore } from "../../../store/authStore";
import { settingsApi, squareApi, SquarePeer } from "../../../api/settings";
import { secretsApi } from "../../../api/secrets";
import { Tooltip } from "../../common/Tooltip";

/** 实例卡片签名三态徽标（square `signature_status`；字段缺省不显示，向后兼容）。 */
const SIGNATURE_BADGES: Record<NonNullable<SquarePeer["signature_status"]>, { text: string; className: string }> = {
  verified: { text: "已验签", className: "bg-[var(--color-success-subtle)] text-[var(--color-success)]" },
  none: { text: "未签名", className: "bg-[var(--color-border-default)] text-[var(--color-text-tertiary)]" },
  invalid: { text: "验签失败", className: "bg-[var(--color-error-subtle)] text-[var(--color-error)]" },
};

interface SquarePreferences {
  /** 广场地址 */
  registryUrl: string;
  /** 是否启用注册 */
  enabled: boolean;
  /** 启动时自动注册 */
  registerOnStart: boolean;
  /** 注册显示名 */
  instanceName: string;
  /** 注册描述 */
  instanceDescription: string;
  /** 实例归属（用户基本信息，表明来源） */
  instanceOwner: string;
  /** 本实例 A2A 端口 */
  instancePort: number;
  /** 心跳间隔（秒） */
  heartbeatIntervalSec: number;
  /** 注册/心跳/发现面鉴权令牌（须与广场 agent_register_token 一致） */
  agentToken: string;
  /** 能力声明列表（Agent Card skills） */
  skills: InstanceSkill[];
}

/** 能力声明（Agent Card skills[] 项）。 */
interface InstanceSkill {
  id: string;
  name: string;
  description: string;
  tags: string[];
}

const DEFAULT_PREFS: SquarePreferences = {
  registryUrl: "http://127.0.0.1:12340",
  enabled: false,
  registerOnStart: true,
  instanceName: "Ava Instance",
  instanceDescription: "Ava 主智能体实例，通过 A2A 提供跨实例协作",
  instanceOwner: "",
  instancePort: 8765,
  heartbeatIntervalSec: 5,
  agentToken: "agent-square-register-token-shared",
  skills: [
    { id: "general-purpose", name: "general-purpose", description: "通用任务委派与执行", tags: ["a2a"] },
  ],
};

/** 服务端键名（snake_case）→ 前端字段映射。 */
const KEY_MAP: Record<keyof SquarePreferences, string> = {
  registryUrl: "registry_url",
  enabled: "enabled",
  registerOnStart: "register_on_start",
  instanceName: "instance_name",
  instanceDescription: "instance_description",
  instanceOwner: "instance_owner",
  instancePort: "instance_port",
  heartbeatIntervalSec: "heartbeat_interval_sec",
  agentToken: "agent_token",
  skills: "skills",
};

function fromServer(raw: Record<string, unknown>): SquarePreferences {
  const prefs = { ...DEFAULT_PREFS };
  const map = prefs as Record<string, unknown>;
  for (const k of Object.keys(KEY_MAP) as (keyof SquarePreferences)[]) {
    const v = raw[KEY_MAP[k]];
    if (v !== undefined) map[k] = v;
  }
  // 确保 skills 为合法数组（服务端可能返回空/缺失）。
  if (!Array.isArray(prefs.skills)) prefs.skills = [];
  return prefs;
}

function toServer(prefs: SquarePreferences): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const k of Object.keys(KEY_MAP) as (keyof SquarePreferences)[]) {
    out[KEY_MAP[k]] = prefs[k];
  }
  return out;
}

interface FieldProps {
  label: string;
  description?: string;
  value: string;
  onChange: (v: string) => void;
  placeholder?: string;
  type?: string;
  /** 只读展示（如广场地址：唯一写入点在登录页企业面板，方案 6.4）。 */
  disabled?: boolean;
}

function TextField({ label, description, value, onChange, placeholder, type = "text", disabled = false }: FieldProps) {
  return (
    <div>
      <label className="mb-1 flex items-center gap-1.5 text-sm font-semibold text-[var(--color-text-primary)]">
        {label}
        {disabled && <Lock size={12} className="text-[var(--color-text-tertiary)]" aria-hidden />}
      </label>
      {description && <p className="mb-1.5 text-xs text-[var(--color-text-tertiary)]">{description}</p>}
      <input
        type={type}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        disabled={disabled}
        className={`h-9 w-full field px-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)] ${
          disabled ? "cursor-not-allowed bg-[var(--color-bg-settings-soft)] opacity-60" : ""
        }`}
      />
    </div>
  );
}

function ToggleRow({
  title,
  description,
  checked,
  onChange,
}: {
  title: string;
  description: string;
  checked: boolean;
  onChange: (v: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-3">
      <div>
        <div className="text-sm font-semibold text-[var(--color-text-primary)]">{title}</div>
        <div className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{description}</div>
      </div>
      <button
        role="switch"
        aria-checked={checked}
        aria-label={title}
        onClick={() => onChange(!checked)}
        className={`relative inline-flex h-7 w-12 shrink-0 rounded-full transition-colors ${
          checked
            ? "bg-[var(--color-accent)]"
            : "border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)]"
        }`}
      >
        <span
          className={`absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition-all ${
            checked ? "translate-x-6" : "translate-x-0.5"
          }`}
        />
      </button>
    </div>
  );
}

/** 广场设置：ava_square 广场连接配置与实例发现。 */
export function SquareSettings() {
  const { addToast } = useToastStore();
  const { user } = useAuthStore();
  const [prefs, setPrefs] = useState<SquarePreferences>(DEFAULT_PREFS);
  const [token, setToken] = useState("");
  const [saving, setSaving] = useState(false);
  const [loading, setLoading] = useState(true);
  const [registering, setRegistering] = useState(false);
  const [peers, setPeers] = useState<SquarePeer[]>([]);
  const [loadingPeers, setLoadingPeers] = useState(false);
  const [page, setPage] = useState(0);
  const [total, setTotal] = useState(0);
  const PAGE_SIZE = 20;

  useEffect(() => {
    settingsApi
      .get()
      .then((raw) => {
        const section = (raw as Record<string, unknown>).square as Record<string, unknown> | undefined;
        if (section) setPrefs(fromServer(section));
      })
      .catch((err) => addToast("error", "加载失败", String(err)))
      .finally(() => setLoading(false));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const update = <K extends keyof SquarePreferences>(key: K, value: SquarePreferences[K]) =>
    setPrefs((p) => ({ ...p, [key]: value }));

  const handleSave = async () => {
    setSaving(true);
    try {
      // 地址唯一写入点在登录页企业面板（方案 5.4 / 6.4）：保存时不上报 registry_url，
      // 后端对 square 分节 patch 亦拒收该键；注册到广场/发现实例继续使用只读地址。
      const payload = toServer(prefs);
      delete payload.registry_url;
      await settingsApi.updateSection("square", payload);
      if (token.trim()) {
        await secretsApi.set("square:token", token.trim());
        setToken("");
      }
      addToast("success", "已保存", "广场设置已更新。");
    } catch (err) {
      addToast("error", "保存失败", String(err));
    } finally {
      setSaving(false);
    }
  };

  const handleRegister = async () => {
    setRegistering(true);
    try {
      await squareApi.register({
        registry_url: prefs.registryUrl,
        port: prefs.instancePort,
        token: token.trim() || undefined,
      });
      addToast("success", "注册成功", `已注册到 ${prefs.registryUrl}`);
      setPeers([]);
    } catch (err) {
      addToast("error", "注册失败", String(err));
    } finally {
      setRegistering(false);
    }
  };

  const loadPeers = useCallback(
    async (targetPage = page) => {
      setLoadingPeers(true);
      try {
        const resp = await squareApi.peers(prefs.registryUrl, PAGE_SIZE, targetPage * PAGE_SIZE);
        setPeers(resp.peers || []);
        setTotal(resp.total ?? (resp.peers || []).length);
        setPage(targetPage);
        addToast("success", "发现完成", `共 ${resp.total ?? 0} 个实例`);
      } catch (err) {
        addToast("error", "发现失败", String(err));
      } finally {
        setLoadingPeers(false);
      }
       
    },
    [prefs.registryUrl, page]
  );

  const totalPages = Math.max(1, Math.ceil(total / PAGE_SIZE));

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-[var(--color-border-subtle)] px-6 py-4 bg-[var(--color-bg-settings)]">
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
            <Network size={16} />
          </div>
          <div>
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">广场设置</h2>
            <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">
              ava_square 广场连接与实例发现
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {loading ? (
            <div className="surface-panel surface-border-default text-center text-[var(--color-text-tertiary)]">
              加载中…
            </div>
          ) : (
            <>
              <section className="surface-panel surface-border-default space-y-4">
                <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">广场连接</h4>
                <TextField
                  label="广场地址"
                  description="企业注册地址由登录页设置，此处不可修改"
                  value={prefs.registryUrl}
                  onChange={(v) => update("registryUrl", v)}
                  placeholder="http://127.0.0.1:12340"
                  disabled
                />
                <TextField
                  label="访问令牌（可选）"
                  description="广场鉴权令牌，仅保存在本地密钥库"
                  value={token}
                  onChange={setToken}
                  type="password"
                  placeholder="Bearer token"
                />
                <div className="divide-y divide-[var(--color-border-subtle)]">
                  <ToggleRow
                    title="启用注册"
                    description="向广场注册本实例"
                    checked={prefs.enabled}
                    onChange={(v) => update("enabled", v)}
                  />
                  <ToggleRow
                    title="启动时自动注册"
                    description="实例启动时自动注册到广场"
                    checked={prefs.registerOnStart}
                    onChange={(v) => update("registerOnStart", v)}
                  />
                </div>
                <div className="grid grid-cols-2 gap-4">
                  <TextField
                    label="注册显示名"
                    value={prefs.instanceName}
                    onChange={(v) => update("instanceName", v)}
                  />
                  <TextField
                    label="本实例 A2A 端口"
                    value={String(prefs.instancePort)}
                    onChange={(v) => update("instancePort", Number(v) || 8765)}
                    type="number"
                  />
                </div>
                <TextField
                  label="实例描述"
                  description="写入 Agent Card，描述本实例能力与用途"
                  value={prefs.instanceDescription}
                  onChange={(v) => update("instanceDescription", v)}
                />
                <TextField
                  label="注册令牌"
                  description="注册 / 心跳 / 发现面鉴权使用，须与广场 agent_register_token 一致（默认值两端同源，通常无需改动）"
                  value={prefs.agentToken}
                  onChange={(v) => update("agentToken", v)}
                  type="password"
                />

                {/* 登录身份：卡片中的登录用户字段由服务端按当前会话自动写入，
                    不可在此手改；未登录时卡片无用户信息。 */}
                <div className="surface-inset-row">
                  <div className="flex items-center gap-2 text-sm font-semibold text-[var(--color-text-primary)]">
                    <User size={14} />
                    卡片登录身份
                  </div>
                  {user ? (
                    <p className="mt-1 text-xs text-[var(--color-text-secondary)]">
                      当前登录：{user.nickname || user.username}
                      <span className="ml-1 text-[var(--color-text-tertiary)]">
                        @{user.username}
                      </span>
                    </p>
                  ) : (
                    <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">当前未登录</p>
                  )}
                </div>

                <TextField
                  label="实例归属"
                  value={prefs.instanceOwner}
                  onChange={(v) => update("instanceOwner", v)}
                  placeholder="例如：你的姓名或团队名"
                />

                <div>
                  <div className="mb-1 flex items-center justify-between">
                    <label className="block text-sm font-semibold text-[var(--color-text-primary)]">能力声明</label>
                    <button
                      onClick={() =>
                        update("skills", [
                          ...prefs.skills,
                          { id: "", name: "", description: "", tags: [] },
                        ])
                      }
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border-default)] px-2 py-1 text-xs font-semibold text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)]"
                    >
                      <Plus size={12} /> 添加技能
                    </button>
                  </div>
                  <p className="mb-2 text-xs text-[var(--color-text-tertiary)]">
                    写入 Agent Card skills，向外部实例宣告本实例能力。留空则使用内置默认。
                  </p>
                  {prefs.skills.length === 0 ? (
                    <div className="dropzone p-3 text-center text-xs text-[var(--color-text-tertiary)]">
                      未配置能力声明，将使用内置默认技能
                    </div>
                  ) : (
                    <div className="space-y-3">
                      {prefs.skills.map((s, i) => (
                        <div
                          key={i}
                          className="surface-inset-row"
                        >
                          <div className="mb-2 flex items-center justify-between">
                            <span className="text-xs font-semibold text-[var(--color-text-tertiary)]">
                              技能 {i + 1}
                            </span>
                            <Tooltip content="删除技能" side="top">
                              <button
                                onClick={() =>
                                  update(
                                    "skills",
                                    prefs.skills.filter((_, idx) => idx !== i)
                                  )
                                }
                                aria-label="删除技能"
                                className="inline-flex h-6 w-6 items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-border-default)] hover:text-[var(--color-error)]"
                              >
                                <Trash2 size={13} />
                              </button>
                            </Tooltip>
                          </div>
                          <div className="grid grid-cols-2 gap-2">
                            <input
                              value={s.id}
                              onChange={(e) => {
                                const next = [...prefs.skills];
                                next[i] = { ...s, id: e.target.value };
                                update("skills", next);
                              }}
                              placeholder="id（唯一标识）"
                              className="h-8 w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 text-xs text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                            />
                            <input
                              value={s.name}
                              onChange={(e) => {
                                const next = [...prefs.skills];
                                next[i] = { ...s, name: e.target.value };
                                update("skills", next);
                              }}
                              placeholder="name（显示名）"
                              className="h-8 w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 text-xs text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                            />
                          </div>
                          <input
                            value={s.description}
                            onChange={(e) => {
                              const next = [...prefs.skills];
                              next[i] = { ...s, description: e.target.value };
                              update("skills", next);
                            }}
                            placeholder="description（能力描述）"
                            className="mt-2 h-8 w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 text-xs text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                          />
                          <input
                            value={s.tags.join(",")}
                            onChange={(e) => {
                              const next = [...prefs.skills];
                              next[i] = {
                                ...s,
                                tags: e.target.value
                                  .split(",")
                                  .map((t) => t.trim())
                                  .filter(Boolean),
                              };
                              update("skills", next);
                            }}
                            placeholder="tags（逗号分隔，如 a2a,general）"
                            className="mt-2 h-8 w-full rounded-md border border-[var(--color-border-default)] bg-[var(--color-bg-settings-soft)] px-2.5 text-xs text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
                          />
                        </div>
                      ))}
                    </div>
                  )}
                </div>

                <TextField
                  label="心跳间隔（秒）"
                  value={String(prefs.heartbeatIntervalSec)}
                  onChange={(v) => update("heartbeatIntervalSec", Number(v) || 5)}
                  type="number"
                />
              </section>

              <div className="flex justify-end">
                <button
                  onClick={handleSave}
                  disabled={saving || loading}
                  className="inline-flex min-w-[120px] items-center justify-center gap-2 rounded-md bg-[var(--color-accent)] px-4 py-2.5 text-sm font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
                >
                  {saving ? <Loader2 size={14} className="animate-spin" /> : <Save size={14} />}
                  保存
                </button>
              </div>

              <section className="surface-panel surface-border-default">
                <div className="mb-3 flex items-center justify-between">
                  <div className="flex items-center gap-2">
                    <Radio size={16} className="text-[var(--color-accent)]" />
                    <h4 className="text-sm font-semibold text-[var(--color-text-primary)]">实例发现</h4>
                  </div>
                  <div className="flex gap-2">
                    <button
                      onClick={handleRegister}
                      disabled={registering}
                      className="inline-flex items-center gap-1.5 rounded-md border border-[var(--color-border-default)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)] disabled:opacity-50"
                    >
                      {registering ? <Loader2 size={13} className="animate-spin" /> : <RefreshCw size={13} />}
                      注册到广场
                    </button>
                    <button
                      onClick={() => loadPeers()}
                      disabled={loadingPeers}
                      className="inline-flex items-center gap-1.5 rounded-md bg-[var(--color-accent)] px-3 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] transition-colors hover:bg-[var(--color-accent-hover)] disabled:opacity-50"
                    >
                      {loadingPeers ? <Loader2 size={13} className="animate-spin" /> : <RefreshCcw size={13} />}
                      发现实例
                    </button>
                  </div>
                </div>

                {peers.length === 0 ? (
                  <div className="dropzone p-5 text-center text-xs text-[var(--color-text-tertiary)]">
                    点击「发现实例」从广场拉取已注册实例
                  </div>
                ) : (
                  <>
                    <div className="space-y-2">
                      {peers.map((p) => {
                        const endpoint = p.card?.url || p.card?.supportedInterfaces?.[0]?.url || `${p.ip || ""}:${p.port || ""}`;
                        const signature = p.signature_status ? SIGNATURE_BADGES[p.signature_status] : null;
                        return (
                          <div key={p.id} className="flex items-center justify-between gap-3 rounded-md border border-[var(--color-border-subtle)] bg-[var(--color-bg-settings-soft)] px-3 py-2.5">
                            <div className="flex min-w-0 items-center gap-3">
                              {p.avatar ? (
                                <img
                                  src={p.avatar}
                                  alt={p.card?.name || p.id}
                                  className="h-8 w-8 shrink-0 rounded-full object-cover"
                                />
                              ) : (
                                <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                                  <User size={14} />
                                </div>
                              )}
                              <div className="min-w-0">
                                <div className="truncate text-sm font-semibold text-[var(--color-text-primary)]">
                                  {p.card?.name || p.id}
                                </div>
                                <div className="flex items-center gap-1.5 truncate text-xs text-[var(--color-text-tertiary)]">
                                  <Server size={11} />
                                  <span className="truncate">{endpoint}</span>
                                </div>
                              </div>
                            </div>
                            <div className="flex shrink-0 items-center gap-1.5">
                              {signature && (
                                <Tooltip content="实例卡片签名状态（TOFU，验签由广场标注）" variant="multiline" side="top">
                                  <span
                                    className={`rounded-full px-2 py-0.5 text-xs font-semibold ${signature.className}`}
                                  >
                                    {signature.text}
                                  </span>
                                </Tooltip>
                              )}
                              <span
                                className={`rounded-full px-2 py-0.5 text-xs font-semibold uppercase ${
                                  p.status === "Active" || p.status === "active"
                                    ? "bg-[var(--color-success-subtle)] text-[var(--color-success)]"
                                    : "bg-[var(--color-border-default)] text-[var(--color-text-tertiary)]"
                                }`}
                              >
                                {p.status || "unknown"}
                              </span>
                            </div>
                          </div>
                        );
                      })}
                    </div>

                    <div className="mt-3 flex items-center justify-between border-t border-[var(--color-border-subtle)] pt-3">
                      <span className="text-xs text-[var(--color-text-tertiary)]">
                        共 {total} 个实例 · 第 {page + 1}/{totalPages} 页
                      </span>
                      <div className="flex items-center gap-1">
                        <Tooltip content="上一页" side="top">
                          <button
                            onClick={() => loadPeers(Math.max(0, page - 1))}
                            disabled={page <= 0 || loadingPeers}
                            aria-label="上一页"
                            className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-[var(--color-border-default)] text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)] disabled:opacity-40"
                          >
                            <ChevronLeft size={14} />
                          </button>
                        </Tooltip>
                        <Tooltip content="下一页" side="top">
                          <button
                            onClick={() => loadPeers(Math.min(totalPages - 1, page + 1))}
                            disabled={page >= totalPages - 1 || loadingPeers}
                            aria-label="下一页"
                            className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-[var(--color-border-default)] text-[var(--color-text-primary)] transition-colors hover:bg-[var(--color-bg-settings-soft)] disabled:opacity-40"
                          >
                            <ChevronRight size={14} />
                          </button>
                        </Tooltip>
                      </div>
                    </div>
                  </>
                )}
              </section>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
