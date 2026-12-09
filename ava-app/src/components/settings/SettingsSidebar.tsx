import { useEffect, useRef, useState } from "react";
import { motion } from "framer-motion";
import { SPRING_DRAG } from "../../constants/motion";
import { User, Cpu, Brain, Archive, Shield, ShieldHalf, Terminal, Search, ArrowLeft, Palette, Globe, Monitor, MessageCircle, Network, Sparkles, Info, Activity, Boxes, Mic, Volume2, Command, Bot, Gauge } from "lucide-react";
import { SettingsTab } from "../../types/ui";
import { toneClass, type IconTone } from "../../constants/iconTones";
import { Tooltip } from "../common/Tooltip";

interface SettingsSidebarProps {
  setCurrentView: (view: "chat") => void;
  activeTab: SettingsTab;
  setActiveTab: (tab: SettingsTab) => void;
}

interface SettingsTabMeta {
  id: SettingsTab;
  label: string;
  description: string;
  group: string;
  icon: React.ReactNode;
  /** 图标语义色调（飞书式克制多彩：图标着色、文字保持中性）。 */
  tone: IconTone;
}

export function SettingsSidebar({ setCurrentView, activeTab, setActiveTab }: SettingsSidebarProps) {
  const [searchQuery, setSearchQuery] = useState("");
  // UX 报告 V9：导航 21 项超出首屏，6px 紧凑滚动条几乎不可见——按滚动位置在
  // 顶部/底部叠加渐隐遮罩，提示该方向还有更多设置项。
  const navRef = useRef<HTMLElement | null>(null);
  const [scrollFades, setScrollFades] = useState({ top: false, bottom: false });
  const updateScrollFades = () => {
    const el = navRef.current;
    if (!el) return;
    setScrollFades({
      top: el.scrollTop > 4,
      bottom: el.scrollTop + el.clientHeight < el.scrollHeight - 4,
    });
  };
  useEffect(() => {
    updateScrollFades();
    // 侧栏高度随窗口变化会改变可滚动性，一并监听。
    const el = navRef.current;
    if (!el) return;
    const ro = new ResizeObserver(updateScrollFades);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  // 搜索过滤改变列表高度后重算。
  useEffect(() => {
    updateScrollFades();
  }, [searchQuery]);

  const tabs: SettingsTabMeta[] = [
    { id: "user", label: "个人中心", description: "账户信息与工作目录", group: "账户与身份", icon: <User size={16} />, tone: "blue" },
    { id: "usage", label: "用量统计", description: "积分余额、用量分布与消耗明细", group: "账户与身份", icon: <Gauge size={16} />, tone: "amber" },
    { id: "butler_avatar", label: "管家形象", description: "管家悬浮球与徽标形象选择", group: "账户与身份", icon: <Bot size={16} />, tone: "rose" },
    { id: "model", label: "模型引擎", description: "LLM 供应商与模型库", group: "Agent 与模型", icon: <Cpu size={16} />, tone: "violet" },
    { id: "memory", label: "记忆管理", description: "跨会话持久记忆（项目级/系统级）", group: "Agent 与模型", icon: <Brain size={16} />, tone: "violet" },
    { id: "archive", label: "历史归档", description: "已归档会话的恢复与彻底删除", group: "Agent 与模型", icon: <Archive size={16} />, tone: "amber" },
    { id: "square", label: "广场设置", description: "ava_square 广场连接与实例发现", group: "Agent 与模型", icon: <Network size={16} />, tone: "violet" },
    { id: "creative", label: "创作设置", description: "AIGC 供应商与创作模型默认配置", group: "能力与工具", icon: <Palette size={16} />, tone: "rose" },
    { id: "comfy", label: "ComfyUI 连接", description: "ComfyUI 实例连接与工作流工具", group: "能力与工具", icon: <Boxes size={16} />, tone: "cyan" },
    { id: "browser", label: "浏览器控制", description: "浏览器控制守护进程与扩展", group: "能力与工具", icon: <Globe size={16} />, tone: "cyan" },
    { id: "search", label: "搜索工具", description: "联网搜索 API Key 配置", group: "能力与工具", icon: <Search size={16} />, tone: "cyan" },
    { id: "computer", label: "桌面控制", description: "桌面自动化与键鼠控制", group: "能力与工具", icon: <Monitor size={16} />, tone: "amber" },
    { id: "voice", label: "语音输入", description: "麦克风听写与实时对话", group: "能力与工具", icon: <Mic size={16} />, tone: "cyan" },
    { id: "tts", label: "语音合成", description: "CosyVoice 语音合成与朗读音色", group: "能力与工具", icon: <Volume2 size={16} />, tone: "cyan" },
    { id: "permission", label: "权限与安全", description: "命令、文件与审计规则", group: "安全与系统", icon: <Shield size={16} />, tone: "green" },
    { id: "sandbox", label: "沙箱隔离", description: "沙箱命令的网络隔离策略", group: "安全与系统", icon: <ShieldHalf size={16} />, tone: "green" },
    { id: "devenv", label: "开发环境", description: "Node/Python 内置运行时", group: "安全与系统", icon: <Terminal size={16} />, tone: "orange" },
    { id: "telemetry", label: "遥测导出", description: "OTLP 上报至 OpenObserve/Langfuse 等", group: "安全与系统", icon: <Activity size={16} />, tone: "cyan" },
    { id: "channel", label: "渠道接入", description: "微信/钉钉/飞书外部聊天接入", group: "能力与工具", icon: <MessageCircle size={16} />, tone: "blue" },
    { id: "skill_learning", label: "自动学习", description: "会话观察与技能自动生成", group: "能力与工具", icon: <Sparkles size={16} />, tone: "green" },
    { id: "quick_command", label: "快捷指令", description: "自定义斜杠指令与提示词模板", group: "能力与工具", icon: <Command size={16} />, tone: "violet" },
    { id: "about", label: "关于", description: "版本信息与检查更新", group: "安全与系统", icon: <Info size={16} />, tone: "blue" },
  ];

  const tabGroups = tabs.reduce<Record<string, SettingsTabMeta[]>>((groups, tab) => {
    const query = searchQuery.trim().toLowerCase();
    const matches = !query || `${tab.label} ${tab.description} ${tab.group}`.toLowerCase().includes(query);
    if (!matches) return groups;
    if (!groups[tab.group]) groups[tab.group] = [];
    groups[tab.group].push(tab);
    return groups;
  }, {});

  return (
    <div className="flex w-[220px] shrink-0 flex-col bg-[var(--color-bg-sidebar)] theme-transition border-r border-[var(--color-border-subtle)]">
      {/* Header with Back Button */}
      <div className="border-b border-[var(--color-border-subtle)] p-4">
        <Tooltip content="返回主界面" side="top" wrapperClassName="mb-3 block w-full">
          <button
            onClick={() => setCurrentView("chat")}
            className="group flex w-full items-center gap-2 rounded-md px-3 py-2 text-[var(--color-text-secondary)] transition-colors hover:text-[var(--color-accent)]"
          >
            <ArrowLeft size={16} className="transition-transform group-hover:-translate-x-0.5" />
            <span className="text-13 font-semibold">返回对话</span>
          </button>
        </Tooltip>

        <div className="relative">
          <Search size={16} className="absolute left-3 top-1/2 -translate-y-1/2 text-[var(--color-text-tertiary)]" />
          <input
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="搜索设置项..."
            className="h-9 w-full field pl-9 pr-3 text-sm text-[var(--color-text-primary)] outline-none transition-colors placeholder:text-[var(--color-text-tertiary)] focus:border-[var(--color-border-focus)]"
          />
        </div>
      </div>

      {/* Navigation List：21 项导航超首屏，滚动时以渐隐遮罩提示该方向还有更多项 */}
      <div className="relative flex min-h-0 flex-1 flex-col">
        <nav
          ref={navRef}
          onScroll={updateScrollFades}
          className="flex-1 overflow-y-auto p-3 custom-scrollbar"
        >
        {Object.entries(tabGroups).map(([group, groupTabs]) => (
          <div key={group} className="mb-5 last:mb-0">
            <div className="px-2 pb-2 text-xs font-semibold text-[var(--color-text-tertiary)]">{group}</div>
            <div className="space-y-1">
              {groupTabs.map((tab) => (
                <button
                  key={tab.id}
                  onClick={() => setActiveTab(tab.id)}
                  className={`relative flex w-full items-center gap-3 rounded-md px-3 py-[5px] text-left transition-colors group ${
                    activeTab === tab.id
                      ? "text-[var(--color-text-primary)]"
                      : "text-[var(--color-text-secondary)] hover:bg-[var(--color-bg-settings-soft)] hover:text-[var(--color-text-primary)]"
                  }`}
                >
                  {/* 选中指示胶囊：layoutId 共享元素，切换设置页时平滑滑动（spring 物理）。 */}
                  {activeTab === tab.id && (
                    <motion.div
                      layoutId="settings-active-pill"
                      transition={SPRING_DRAG}
                      className="absolute inset-0 rounded-md bg-[var(--color-bg-active)]"
                      aria-hidden="true"
                    />
                  )}
                  <div className={`relative shrink-0 ${toneClass(tab.tone).icon}`}>
                    {tab.icon}
                  </div>
                  <div className="relative min-w-0">
                    <div className="truncate text-13 font-semibold tracking-normal">{tab.label}</div>
                  </div>
                </button>
              ))}
            </div>
          </div>
        ))}
        {Object.keys(tabGroups).length === 0 && (
          <div className="px-3 py-10 text-center text-sm text-[var(--color-text-tertiary)]">没有匹配的设置项</div>
        )}
        </nav>
        {scrollFades.top && (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-0 top-0 h-7"
            style={{ background: "linear-gradient(to bottom, var(--color-bg-sidebar), transparent)" }}
          />
        )}
        {scrollFades.bottom && (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-0 bottom-0 h-7"
            style={{ background: "linear-gradient(to top, var(--color-bg-sidebar), transparent)" }}
          />
        )}
      </div>
    </div>
  );
}
