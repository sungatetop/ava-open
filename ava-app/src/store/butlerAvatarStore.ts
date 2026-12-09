/**
 * 管家形象（悬浮球 / 徽标 logo）选择状态。
 *
 * 形象清单来自 `public/brand/butlers/`（Ava 管家角色选型素材，256px 预压缩）；
 * 用户在设置页「管家形象」中挑选，选中后悬浮球与管家标题条徽标统一替换。
 * 未选择（`null`）时保持默认的品牌服务铃徽标。
 * 选择持久化到 localStorage，与浮窗位置（overlayStore）同口径。
 */

import { create } from "zustand";

export interface ButlerAvatarOption {
  id: string;
  label: string;
  /** public/ 下的绝对路径（Tauri 多窗口同 bundle 均可用）。 */
  src: string;
}

const AVATAR_KEY = "ava.butler.avatar";

/** 内置管家形象库（与 public/brand/butlers/ 一一对应）。 */
export const BUTLER_AVATARS: ButlerAvatarOption[] = [
  { id: "b01_penguin", label: "企鹅管家", src: "/brand/butlers/b01_butler_penguin.png" },
  { id: "b02_robot", label: "机器人管家", src: "/brand/butlers/b02_butler_robot.png" },
  { id: "b03_owl", label: "猫头鹰管家", src: "/brand/butlers/b03_butler_owl.png" },
  { id: "b04_cat", label: "猫咪管家", src: "/brand/butlers/b04_butler_cat_gentleman.png" },
  { id: "b05_cloud", label: "云朵管家", src: "/brand/butlers/b05_butler_cloud_spirit.png" },
  { id: "b06_ghost", label: "小幽灵管家", src: "/brand/butlers/b06_butler_ghost_helper.png" },
  { id: "b07_bear", label: "小熊管家", src: "/brand/butlers/b07_butler_bear.png" },
  { id: "b08_chibi", label: "执事少年", src: "/brand/butlers/b08_butler_human_chibi.png" },
  { id: "b09_rabbit", label: "兔子管家", src: "/brand/butlers/b09_butler_rabbit.png" },
  { id: "b10_teapot", label: "茶壶管家", src: "/brand/butlers/b10_butler_teapot.png" },
  { id: "b11_dragon", label: "小龙管家", src: "/brand/butlers/b11_butler_dragon.png" },
  { id: "b12_fox", label: "狐狸管家", src: "/brand/butlers/b12_butler_fox.png" },
  { id: "b13_axolotl", label: "六角恐龙管家", src: "/brand/butlers/b13_butler_axolotl.png" },
  { id: "b14_mushroom", label: "蘑菇管家", src: "/brand/butlers/b14_butler_mushroom.png" },
  { id: "b15_bulb", label: "灯泡管家", src: "/brand/butlers/b15_butler_bulb_bot.png" },
  { id: "b16_duck", label: "鸭子管家", src: "/brand/butlers/b16_butler_duck.png" },
  { id: "b17_hedgehog", label: "刺猬管家", src: "/brand/butlers/b17_butler_hedgehog.png" },
  { id: "b18_frog", label: "青蛙管家", src: "/brand/butlers/b18_butler_frog.png" },
  { id: "b19_star", label: "星星管家", src: "/brand/butlers/b19_butler_star_sprite.png" },
  { id: "b20_panda", label: "熊猫管家", src: "/brand/butlers/b20_butler_panda.png" },
  { id: "b21_hamster", label: "仓鼠管家", src: "/brand/butlers/b21_butler_hamster.png" },
  { id: "b22_corgi", label: "柯基管家", src: "/brand/butlers/b22_butler_corgi.png" },
  { id: "b23_snail", label: "蜗牛管家", src: "/brand/butlers/b23_butler_snail.png" },
  { id: "b24_otter", label: "水獭管家", src: "/brand/butlers/b24_butler_otter.png" },
];

/** 读取持久化选择（缺失/损坏回退默认徽标）。 */
function loadAvatarId(): string | null {
  try {
    const raw = localStorage.getItem(AVATAR_KEY);
    if (!raw) return null;
    const id = JSON.parse(raw) as string;
    return BUTLER_AVATARS.some((a) => a.id === id) ? id : null;
  } catch {
    return null;
  }
}

function saveAvatarId(id: string | null): void {
  try {
    if (id === null) {
      localStorage.removeItem(AVATAR_KEY);
    } else {
      localStorage.setItem(AVATAR_KEY, JSON.stringify(id));
    }
  } catch (err) {
    console.debug("[butler-avatar] 管家形象持久化失败:", err);
  }
}

interface ButlerAvatarState {
  /** 当前选中的形象 id；null = 默认品牌服务铃徽标。 */
  avatarId: string | null;
  /** 设置管家形象（null 恢复默认），内部落盘。 */
  setAvatarId: (id: string | null) => void;
}

export const useButlerAvatarStore = create<ButlerAvatarState>((set) => ({
  avatarId: loadAvatarId(),
  setAvatarId: (id) =>
    set(() => {
      saveAvatarId(id);
      return { avatarId: id };
    }),
}));

/**
 * 跨窗口同步：管家悬浮球是独立 Tauri WebviewWindow，其 store 实例在窗口创建时
 * 就读完了 localStorage；主窗口里改选形象后，靠 storage 事件（同源其他窗口均
 * 收到，发起方不收）把最新值搬回本窗口的 store。与 useTheme 的跨窗口主题同步
 * 同一机制。
 */
function initStorageSync(): void {
  window.addEventListener("storage", (e) => {
    if (e.key !== AVATAR_KEY && e.key !== null) return;
    useButlerAvatarStore.setState({ avatarId: loadAvatarId() });
  });
}

if (typeof window !== "undefined") {
  initStorageSync();
}

/** 按当前选择解析形象项（null / 未知 id 返回 null，调用方回退默认徽标）。 */
export function resolveAvatar(id: string | null): ButlerAvatarOption | null {
  if (id === null) return null;
  return BUTLER_AVATARS.find((a) => a.id === id) ?? null;
}
