import { motion } from "framer-motion";

/* ── 背景层：渐变网格 + 浮动 blob ── */
export const MeshBackground: React.FC = () => {
  return (
    <div className="pointer-events-none absolute inset-0 overflow-hidden">
      {/* 渐变网格底色 */}
      <div
        className="absolute inset-0"
        style={{
          background: `
            radial-gradient(ellipse 50% 40% at 15% 20%, var(--auth-mesh-1), transparent 60%),
            radial-gradient(ellipse 45% 35% at 85% 15%, var(--auth-mesh-2), transparent 60%),
            radial-gradient(ellipse 40% 30% at 75% 85%, var(--auth-mesh-3), transparent 60%),
            radial-gradient(ellipse 50% 40% at 20% 80%, var(--auth-mesh-4), transparent 60%),
            var(--auth-bg)
          `,
          filter: "saturate(1.05)",
        }}
      />
      {/* 浮动 blob */}
      <motion.div
        className="absolute rounded-full"
        style={{
          width: 320,
          height: 320,
          top: "10%",
          left: "5%",
          background: "var(--auth-mesh-1)",
          filter: "blur(60px)",
          opacity: 0.5,
        }}
        animate={{ x: [0, 40, 0], y: [0, -30, 0], scale: [1, 1.08, 1] }}
        transition={{ duration: 14, repeat: Infinity, ease: "easeInOut" }}
      />
      <motion.div
        className="absolute rounded-full"
        style={{
          width: 280,
          height: 280,
          top: "60%",
          right: "8%",
          background: "var(--auth-mesh-2)",
          filter: "blur(60px)",
          opacity: 0.5,
        }}
        animate={{ x: [0, -30, 0], y: [0, 40, 0], scale: [1, 1.1, 1] }}
        transition={{ duration: 16, repeat: Infinity, ease: "easeInOut", delay: -4 }}
      />
      <motion.div
        className="absolute rounded-full"
        style={{
          width: 240,
          height: 240,
          bottom: "5%",
          left: "40%",
          background: "var(--auth-mesh-4)",
          filter: "blur(60px)",
          opacity: 0.45,
        }}
        animate={{ x: [0, 30, 0], y: [0, -20, 0], scale: [1, 1.12, 1] }}
        transition={{ duration: 18, repeat: Infinity, ease: "easeInOut", delay: -8 }}
      />
    </div>
  );
};
