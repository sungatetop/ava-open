// 产物视觉共享模块：类型图标 / 类型配色。
// 自 TurnSummary（三卡合一后退役）迁出，供工作面板生成列表与交付卡片复用。
import {
  FileText,
  Image as ImageIcon,
  Film,
  Table,
  FileCode,
  Globe,
} from "lucide-react";
import { artifactTone, toneClass } from "../../constants/iconTones";

// 类型图标与配色（供卡片与其它视图复用）。
export const typeIcons: Record<string, React.ReactNode> = {
  image: <ImageIcon size={16} />,
  video: <Film size={16} />,
  audio: <Film size={16} />,
  html: <Globe size={16} />,
  word: <FileText size={16} />,
  code: <FileCode size={16} />,
  spreadsheet: <Table size={16} />,
  markdown: <FileText size={16} />,
  text: <FileText size={16} />,
  file: <FileText size={16} />,
};

// 类型配色：产物类型 → tone token（图标着色 + 小面积徽标底，克制多彩）。
export const typeAccent: Record<string, string> = Object.fromEntries(
  Object.keys(typeIcons).map((type) => [type, toneClass(artifactTone(type)).chip]),
);
