-- v5: 自动化（tasks）表，统一存于 user.db
-- ScheduledTask 模型：描述 + 调度表达式（cron / */5m / at:ISO）+ 提示词 + 工作目录。
-- status: Idle / Running / Success / Failed(<err>)；enabled 用 0/1 表示。

CREATE TABLE IF NOT EXISTS tasks (
    id           TEXT PRIMARY KEY,
    description  TEXT NOT NULL,
    cron         TEXT NOT NULL,
    prompt       TEXT NOT NULL,
    workspace_path TEXT,
    enabled      INTEGER NOT NULL DEFAULT 1,
    last_run     TEXT,
    next_run     TEXT,
    created_at   TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    status       TEXT NOT NULL DEFAULT 'Idle'
);
