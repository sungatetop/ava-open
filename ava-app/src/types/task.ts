// 自动化任务类型（镜像后端 ava-server/src/tasks.rs 的 ScheduledTask / TaskStatus / SessionMode）。

/** 任务状态：空闲 / 运行中 / 成功 / 失败（携带错误信息）。 */
export type TaskStatus =
  | "Idle"
  | "Running"
  | "Success"
  | { Failed: string };

/** 会话模式：独立会话（每次触发新建）/ 单会话（绑定持久会话跨轮复用）。 */
export type SessionMode = "independent" | "single";

/** 任务来源：owner（用户创建，缺省）/ butler（管家经 schedule_task 自设，A2-1）。 */
export type TaskSource = "owner" | "butler";

/** 自动化任务实体。 */
export interface ScheduledTask {
  id: string;
  description: string;
  cron: string;
  prompt: string;
  workspace_path?: string | null;
  session_mode: SessionMode;
  /** 任务来源（缺省 owner；butler 任务触发时投递提醒信件而非派生执行会话）。 */
  source: TaskSource;
  /** 单会话模式绑定的会话 id（仅 single 模式有值）。 */
  session_id?: string | null;
  enabled: boolean;
  last_run: string | null;
  next_run: string | null;
  created_at: string;
  status: TaskStatus;
}

/** 创建/更新任务的输入。 */
export interface TaskInput {
  description: string;
  cron: string;
  prompt: string;
  workspace_path?: string | null;
  session_mode: SessionMode;
}
