import { create } from "zustand";
import { authApi, AuthUser } from "../api/auth";
import { enterpriseApi, EnterpriseRegisterResult } from "../api/enterprise";
import { getSessionToken, setSessionToken } from "../api/client";
import { resetUserDataStores, syncEnvAnchor, wipeUserLocalStorage } from "./userDataReset";
import type {
  AuthAuthority,
  EnterpriseLoginPayload,
  EnterpriseRegisterPayload,
} from "../types/enterprise";

/** 中国大陆手机号（与 ava-server 企业网关前置校验一致，方案 4.7 / 5.6.4）。 */
const PHONE_PATTERN = /^1[3-9]\d{9}$/;
/** authority 拉取重试：覆盖 Tauri 壳 spawn 边车的启动竞态期。 */
const AUTHORITY_ATTEMPTS = 3;
const AUTHORITY_RETRY_DELAY_MS = 700;

interface AuthState {
  user: AuthUser | null;
  checking: boolean;
  /** 当前账号数据目录（后端 data_dir；产物越界打开校验用，登出置空）。 */
  dataDir: string | null;
  /** 注册权威源（决策 D5）：启动经 GET /v1/auth/authority 感知，登录页据此切换表单形态。 */
  authority: AuthAuthority;
  /** 企业广场地址（authority=square 时由后端配置提供；唯一写入点在登录页企业面板）。 */
  registryUrl: string | null;
  /** 初始化：恢复登录态并感知注册权威源。 */
  init: () => Promise<void>;
  /** 拉取 /v1/auth/authority 并缓存；失败时保持当前值（默认 local）。 */
  fetchAuthority: () => Promise<void>;
  login: (username: string, password: string, remember?: boolean) => Promise<void>;
  register: (username: string, password: string, nickname?: string) => Promise<void>;
  /** 企业登录（account = 手机号或邮箱）：成功后写入本地会话，权威源切换为 square。 */
  enterpriseLogin: (payload: EnterpriseLoginPayload) => Promise<void>;
  /** 企业注册：成功建立会话；202 pending 返回结果且不建立会话（调用方提示等待审批）。 */
  enterpriseRegister: (payload: EnterpriseRegisterPayload) => Promise<EnterpriseRegisterResult>;
  logout: () => Promise<void>;
  updateProfile: (patch: { nickname?: string; avatar?: string; email?: string }) => Promise<void>;
  changePassword: (oldPassword: string, newPassword: string) => Promise<void>;
}

export const useAuthStore = create<AuthState>((set, get) => ({
  user: null,
  checking: true,
  dataDir: null,
  authority: "local",
  registryUrl: null,

  init: async () => {
    const token = getSessionToken();
    if (!token) {
      // 未登录：先感知权威源，登录页据此呈现本地/企业表单形态。
      await get().fetchAuthority();
      set({ checking: false });
      return;
    }
    // Tauri 壳 spawn 边车到其监听端口存在延迟：启动竞态期 `/v1/auth/me` 网络失败
    // 不代表 token 失效。仅 401 清除登录态；网络/服务端错误重试等待边车就绪，
    // 持续不可达则保留 token（下次刷新/启动可恢复），进入登录页。
    const MAX_ATTEMPTS = 15;
    for (let attempt = 0; ; attempt++) {
      try {
        const { user, data_dir } = await authApi.me();
        // 环境锚点校验（P0-1）：恢复登录也校验 (data_dir, user_id)，清理崩溃
        // 残留或数据目录切换后的 localStorage 用户态，防止跨环境串显。
        syncEnvAnchor(data_dir, user.id);
        set({ user, dataDir: data_dir, checking: false });
        void get().fetchAuthority();
        return;
      } catch (err) {
        const status = (err as Error & { status?: number }).status;
        if (status === 401) {
          setSessionToken(null);
          set({ user: null, dataDir: null, checking: false });
          void get().fetchAuthority();
          return;
        }
        if (attempt < MAX_ATTEMPTS - 1) {
          await new Promise((resolve) => setTimeout(resolve, 1000));
          continue;
        }
        set({ user: null, dataDir: null, checking: false });
        void get().fetchAuthority();
        return;
      }
    }
  },

  fetchAuthority: async () => {
    // 边车启动竞态期可能暂不可达：短重试后放弃并保持默认 local（登录页仍可手动进企业面板）。
    for (let attempt = 0; ; attempt++) {
      try {
        const info = await enterpriseApi.authority();
        set({
          authority: info.authority === "square" ? "square" : "local",
          registryUrl: info.registry_url ?? null,
        });
        return;
      } catch {
        if (attempt >= AUTHORITY_ATTEMPTS - 1) return;
        await new Promise((resolve) => setTimeout(resolve, AUTHORITY_RETRY_DELAY_MS));
      }
    }
  },

  login: async (username, password, remember) => {
    const { token, user, data_dir } = await authApi.login(username, password, remember);
    setSessionToken(token);
    // 登录成功兜底（P0-1）：锚点不匹配（上一账号/其它数据目录残留）即清库。
    syncEnvAnchor(data_dir, user.id);
    // 本地登录成功：后端已把权威源回落为 local，本地同步（对齐企业登录写入 square 的约定）。
    set({ user, dataDir: data_dir, authority: "local" });
  },

  register: async (username, password, nickname) => {
    const { token, user, data_dir } = await authApi.register(username, password, nickname);
    setSessionToken(token);
    syncEnvAnchor(data_dir, user.id);
    set({ user, dataDir: data_dir, authority: "local" });
  },

  enterpriseLogin: async (payload) => {
    const { token, user, data_dir } = await enterpriseApi.login(payload);
    setSessionToken(token);
    syncEnvAnchor(data_dir, user.id);
    // 企业登录成功后后端已落盘 auth.authority=square，本地同步避免登出后表单形态回退。
    set({ user, dataDir: data_dir, authority: "square" });
  },

  enterpriseRegister: async (payload) => {
    // 前端即时报错（不发请求）：与 ava-server 网关前置校验一致（方案 5.6.4 步骤 2）。
    const name = payload.name.trim();
    const email = payload.email.trim();
    const phone = payload.phone.trim();
    if (!name) throw new Error("请填写姓名");
    if (!email || !email.includes("@")) throw new Error("请填写有效邮箱");
    if (!phone) throw new Error("请填写手机号");
    if (!PHONE_PATTERN.test(phone)) throw new Error("手机号格式不正确");
    if (payload.password.length < 8) throw new Error("密码至少 8 位");

    const result = await enterpriseApi.register({
      ...payload,
      name,
      email,
      phone,
      dept: payload.dept?.trim() || undefined,
      position: payload.position?.trim() || undefined,
    });
    if ("status" in result && result.status === "pending") {
      // 待管理员审批：不建立会话，停留在登录页，由调用方展示提示。
      return result;
    }
    if ("token" in result) {
      setSessionToken(result.token);
      syncEnvAnchor(result.data_dir, result.user.id);
      set({ user: result.user, dataDir: result.data_dir, authority: "square" });
    }
    return result;
  },

  logout: async () => {
    try {
      await authApi.logout();
    } catch (err) {
      // 登出守卫（用户级数据隔离阶段四）：后端存在进行中的 run 时返回 409，
      // 保持登录态并把错误上抛，由调用方 toast 提示先停止会话；其余失败
      // （网络/边车不可达）仍按登出处理，避免卡在无法退出的状态。
      if ((err as Error & { status?: number }).status === 409) throw err;
    }
    // 集中清空用户数据态（会话/通知/编排/群聊等），防止切号后内存串显；
    // 会话与工作空间随重新登录由 initChat 重建。同步清空用户态 localStorage
    // 键（butler 产物清单、会话草稿、默认工作区等，P0-1 缺陷 ①）。
    resetUserDataStores();
    wipeUserLocalStorage();
    setSessionToken(null);
    set({ user: null, dataDir: null });
  },

  updateProfile: async (patch) => {
    const { user } = await authApi.updateProfile(patch);
    set({ user });
  },

  changePassword: async (oldPassword, newPassword) => {
    await authApi.changePassword(oldPassword, newPassword);
  },
}));

// ---- 运行期 401 全局登出（UX 评审 P0-2）----
// client.ts 请求遇到 401 且存在会话 token 时派发 `ava:unauthorized`；此处统一
// 登出并回落登录页（user 清空后 App 门控自动切 AuthPage）。幂等防重入：处理
// 期间的重复派发（并发请求各自 401）与登出后的派发（user 已空）均忽略，避免
// logout 内部再次 401 造成递归循环。登出 409 异常保持吞掉——token 已失效场景
// 后端不会返回 409，网络失败也已按登出收敛（见 logout 内守卫）。
let unauthorizedHandling = false;
if (typeof window !== "undefined") {
  window.addEventListener("ava:unauthorized", () => {
    if (unauthorizedHandling || !useAuthStore.getState().user) return;
    unauthorizedHandling = true;
    void useAuthStore
      .getState()
      .logout()
      .catch(() => {})
      .finally(() => {
        unauthorizedHandling = false;
      });
  });
}
