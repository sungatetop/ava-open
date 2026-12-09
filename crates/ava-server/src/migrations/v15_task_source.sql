-- v15: tasks 表增加来源列（A2-1 管家自设任务）。
-- 存量任务默认 'owner'（用户创建），调度行为零变化；butler 经 schedule_task
-- 自设的任务标记 'butler'，调度器按来源分支触发（信件型，不派生 task 会话）。
ALTER TABLE tasks ADD COLUMN source TEXT NOT NULL DEFAULT 'owner';
