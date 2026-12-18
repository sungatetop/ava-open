import { useState } from "react";
import { motion } from "framer-motion";
import { Sparkles } from "lucide-react";
import { useToastStore } from "../../store/toastStore";
import { Modal } from "../common/Modal";
import { EASE_OUT } from "../../constants/motion";

/* ── 顶部品牌栏 ── */
/** 团队试用联系邮箱（申请试用弹窗展示）。 */
const TRIAL_CONTACT_EMAIL = "scaling_agent@126.com";

export const TopBar: React.FC = () => {
  const { addToast } = useToastStore();
  const [trialOpen, setTrialOpen] = useState(false);

  const copyEmail = () => {
    navigator.clipboard.writeText(TRIAL_CONTACT_EMAIL).then(() => {
      addToast("success", "已复制", `联系邮箱 ${TRIAL_CONTACT_EMAIL} 已复制到剪贴板`);
    });
  };

  return (
    <header className="relative z-10 flex items-center justify-between px-6 py-5 sm:px-12">
      <motion.div
        initial={{ opacity: 0, y: -8 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.6, ease: EASE_OUT }}
        className="flex items-center gap-3"
      >
        <div
          className="grid h-9 w-9 place-items-center rounded-md"
          style={{
            background: "var(--auth-accent-gradient)",
            boxShadow: "0 8px 20px -6px rgba(0, 0, 0, 0.35)",
          }}
        >
          <div className="relative z-10">
            <Sparkles size={18} className="text-white" />
          </div>
        </div>
        <div
          className="text-22 font-medium tracking-tight"
          style={{ fontFamily: "var(--font-serif)", color: "var(--auth-ink)" }}
        >
          Ava{" "}
          <em
            className="italic font-normal"
            style={{ color: "var(--auth-accent)" }}
          >
            Studio
          </em>
        </div>
      </motion.div>

      <motion.div
        initial={{ opacity: 0, y: -8 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.6, ease: EASE_OUT, delay: 0.1 }}
        className="flex items-center gap-2"
      >
        <button
          type="button"
          onClick={() => setTrialOpen(true)}
          className="inline-flex items-center gap-1.5 rounded-full px-3.5 py-2 text-xs font-medium transition-all hover:-translate-y-0.5"
          style={{
            background: "var(--auth-ink)",
            color: "var(--auth-bg)",
          }}
        >
          申请团队试用
        </button>
      </motion.div>

      {/* 申请团队试用弹窗：展示联系邮箱 */}
      <Modal
        isOpen={trialOpen}
        onClose={() => setTrialOpen(false)}
        title="申请团队试用"
        size="sm"
      >
        <div className="space-y-4">
          <p className="text-14 leading-relaxed text-[var(--color-text-secondary)]">
            团队版支持多人协作、统一管理与专属配额，并支持 Ava Square 私有化部署。如需开通团队试用，请通过邮件与我们联系，并附上团队名称、规模与使用场景。
          </p>
          <div className="field flex items-center justify-between gap-3 px-3.5 py-2.5">
            <span className="min-w-0 truncate text-14 font-medium text-[var(--color-text-primary)]">
              {TRIAL_CONTACT_EMAIL}
            </span>
            <button
              type="button"
              onClick={copyEmail}
              className="shrink-0 rounded-sm px-3 py-1.5 text-xs font-semibold text-[var(--color-text-on-accent)] bg-[var(--color-accent)] hover:bg-[var(--color-accent-hover)] transition-colors"
            >
              复制邮箱
            </button>
          </div>
        </div>
      </Modal>
    </header>
  );
};
