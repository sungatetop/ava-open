import { Layers, type LucideIcon } from "lucide-react";

interface PlaceholderViewProps {
  title: string;
  description?: string;
  /** 占位图标（lucide 组件），缺省用 Layers 呼应「模块占位」语义。 */
  icon?: LucideIcon;
}

export function PlaceholderView({ title, description, icon: Icon = Layers }: PlaceholderViewProps) {
  return (
    <div className="flex h-full flex-col items-center justify-center bg-[var(--color-bg-app)] theme-transition">
      <div className="empty-state">
        <div className="es-ico">
          <Icon size={22} />
        </div>
        <div className="es-title">{title}</div>
        <div className="es-sub">{description || "此模块正在准备中"}</div>
      </div>
    </div>
  );
}
