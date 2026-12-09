-- v12: 任务会话模式（单会话/独立会话）
-- session_mode: independent（每次触发新建会话，默认，向后兼容）/ single（绑定持久会话跨轮复用）；
-- session_id: 单会话模式下绑定的会话 id（首次触发时创建并回填；切回 independent 时清空）。

ALTER TABLE tasks ADD COLUMN session_mode TEXT NOT NULL DEFAULT 'independent';
ALTER TABLE tasks ADD COLUMN session_id TEXT;
