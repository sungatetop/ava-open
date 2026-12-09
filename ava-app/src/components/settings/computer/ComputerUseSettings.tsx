import { useEffect, useRef, useState } from "react";
import { Monitor, Shield, MousePointerClick, Keyboard, Camera, Loader2 } from "lucide-react";
import { computerUseApi } from "../../../api/computerUse";
import { useToastStore } from "../../../store/toastStore";

/** 能力项。 */
const CAPABILITIES = [
  { icon: Camera, title: "屏幕截图", desc: "捕获当前屏幕画面，供 Agent 视觉理解界面。" },
  { icon: MousePointerClick, title: "鼠标控制", desc: "移动、点击、拖拽、滚动，操作界面元素。" },
  { icon: Keyboard, title: "键盘输入", desc: "模拟按键与文本输入，填写表单与触发快捷键。" },
];

export function ComputerUseSettings() {
  const { addToast } = useToastStore();
  const [enabled, setEnabled] = useState(false);
  const [loading, setLoading] = useState(true);
  const [toggling, setToggling] = useState(false);
  const mountedRef = useRef(true);

  const fetchSettings = async () => {
    try {
      const data = await computerUseApi.get();
      if (mountedRef.current) setEnabled(data.enabled);
    } catch (err) {
      console.error("获取 Computer Use 设置失败:", err);
    } finally {
      if (mountedRef.current) setLoading(false);
    }
  };

  useEffect(() => {
    mountedRef.current = true;
    fetchSettings();
    return () => {
      mountedRef.current = false;
    };
     
  }, []);

  const handleToggle = async (next: boolean) => {
    setToggling(true);
    try {
      const data = await computerUseApi.update(next);
      if (mountedRef.current) setEnabled(data.enabled);
      addToast(
        "success",
        next ? "已启用屏幕控制" : "已禁用屏幕控制",
        next ? "Agent 现在可以操控桌面应用。" : "Agent 将无法再操控桌面。"
      );
    } catch (err) {
      addToast("error", "设置失败", String(err));
    } finally {
      setToggling(false);
    }
  };

  if (loading) {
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
            <h2 className="text-lg font-semibold text-[var(--color-text-primary)]">屏幕控制</h2>
            <p className="mt-1 text-xs text-[var(--color-text-tertiary)]">
              让 Agent 通过截图与键鼠操作控制真实桌面，完成自动化任务。
            </p>
          </div>
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-6">
        <div className="mx-auto max-w-4xl space-y-5">
          {/* 总开关 */}
          <section className="surface-panel surface-border-default">
            <div className="mb-4 flex items-center gap-3 border-b border-[var(--color-border-subtle)] pb-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                <Monitor size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">Computer Use</h4>
                <p className="text-xs text-[var(--color-text-secondary)]">桌面自动化能力总开关</p>
              </div>
            </div>

            <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
              <div>
                <div className="mb-1 text-sm font-semibold text-[var(--color-text-primary)]">
                  {enabled ? "已启用" : "已禁用"}
                </div>
                <p className="text-xs text-[var(--color-text-tertiary)]">
                  {enabled
                    ? "Agent 可执行截图、鼠标与键盘操作来控制桌面应用。"
                    : "默认关闭。开启后 Agent 才能操控桌面。"}
                </p>
              </div>
              <button
                onClick={() => handleToggle(!enabled)}
                disabled={toggling}
                aria-label="桌面自动化能力总开关"
                className={`relative inline-flex h-7 w-12 shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
                  enabled ? "bg-[var(--color-accent)]" : "bg-[var(--color-bg-settings-soft)] border border-[var(--color-border-default)]"
                }`}
                aria-pressed={enabled}
              >
                <span
                  className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition-transform ${
                    enabled ? "translate-x-6" : "translate-x-1"
                  }`}
                />
              </button>
            </div>
          </section>

          {/* 能力列表 */}
          <section className="surface-panel surface-border-default">
            <h4 className="mb-4 text-base font-semibold text-[var(--color-text-primary)]">支持的能力</h4>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              {CAPABILITIES.map((cap) => (
                <div
                  key={cap.title}
                  className="flex items-start gap-3 surface-inset-row"
                >
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-[var(--color-accent-subtle)] text-[var(--color-accent)]">
                    <cap.icon size={15} />
                  </div>
                  <div>
                    <div className="text-sm font-semibold text-[var(--color-text-primary)]">{cap.title}</div>
                    <p className="mt-0.5 text-xs text-[var(--color-text-tertiary)]">{cap.desc}</p>
                  </div>
                </div>
              ))}
            </div>
          </section>

          {/* 安全提示 */}
          <section className="rounded-lg border border-[var(--color-warning)]/20 bg-[var(--color-warning)]/5 p-5">
            <div className="flex items-start gap-3">
              <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md bg-[var(--color-warning)]/10 text-[var(--color-warning)]">
                <Shield size={16} />
              </div>
              <div>
                <h4 className="text-base font-semibold text-[var(--color-text-primary)]">安全提示</h4>
                <ul className="mt-2 space-y-1.5 text-xs leading-relaxed text-[var(--color-text-secondary)]">
                  <li>· 屏幕控制会真实操作系统桌面，请仅在可信环境中使用。</li>
                  <li>· 复杂自动化任务由专用子智能体分步执行，并实时汇报进度。</li>
                </ul>
              </div>
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
