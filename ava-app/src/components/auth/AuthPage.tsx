import { useState } from "react";
import { AnimatePresence } from "framer-motion";
import { EnterprisePanel } from "./EnterprisePanel";
import { GlassCard, type AuthMode } from "./AuthGlassCard";
import { MeshBackground } from "./AuthMeshBackground";
import { Narrative } from "./AuthNarrative";
import { TopBar } from "./AuthTopBar";

/* ============================================================
 * Ava · Glass Studio Login
 * 基于方案 B：精致玻璃态浅色风格，面向办公与知识工作者
 * 设计令牌见 design-tokens.css 中 --auth-* 前缀变量
 * 兼容 ava 的 API 契约：支持 登录/注册 双模式、remember 参数、错误通过 throw 抛出
 * ============================================================ */

/* ── 主组件 ── */
/** 登录 / 注册页。 */
export function AuthPage() {
  const [mode, setMode] = useState<AuthMode>("login");
  // 卡片视图：local = 本地/企业形态主表单；enterprise = 底部企业面板（独立链接入口，非第三个分段 tab）。
  const [view, setView] = useState<"local" | "enterprise">("local");

  return (
    <div
      className="relative min-h-0 flex-1 overflow-y-auto"
      style={{ background: "var(--auth-bg)" }}
    >
      <MeshBackground />

      <div className="relative z-10 flex min-h-full flex-col">
        <TopBar />

        {/* min-h-fit：低视口下列表内容高于剩余空间时，main 不再被 flex 收缩
            压到可视区高度（否则卡片内容溢出被裁切且外层无滚动条，UX 报告 N-4）。 */}
        <main className="mx-auto grid min-h-fit w-full max-w-[1240px] flex-1 grid-cols-1 gap-8 px-6 py-4 sm:px-12 lg:grid-cols-[1fr_480px] lg:gap-16 lg:px-12">
          <Narrative />
          <AnimatePresence mode="wait">
            {view === "enterprise" ? (
              <EnterprisePanel key="enterprise" onBack={() => setView("local")} />
            ) : (
              <GlassCard
                key="local"
                mode={mode}
                setMode={setMode}
                onOpenEnterprise={() => setView("enterprise")}
              />
            )}
          </AnimatePresence>
        </main>

        <footer
          className="relative z-10 flex flex-wrap items-center justify-between gap-3 px-6 py-5 text-11 sm:px-12"
          style={{ color: "var(--auth-ink-mute)" }}
        >
          <span>© 2026 Ava Systems · 为办公与创作而生</span>
          <div className="flex gap-4">
            <span>服务条款</span>
            <span>隐私政策</span>
            <span>v1.0.0</span>
          </div>
        </footer>
      </div>
    </div>
  );
}
