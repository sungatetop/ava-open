-- v3: 多工作空间管理表，统一存于 user.db
-- 记录已注册的工作空间路径、展示名与创建时间。

CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    path TEXT UNIQUE NOT NULL,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
