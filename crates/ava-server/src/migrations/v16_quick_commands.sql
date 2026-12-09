-- v16: 快捷指令（用户自定义斜杠指令 + 提示词模板）。
-- 输入区以 `/` 触发候选，选中后把模板展开进输入框（`{+}` 为参数占位，光标落于该处）。
-- name 为协议触发词（小写、不含 `/`），title 为展示名，二者分离避免中文触发词歧义；
-- enabled 支持停用而不删除，sort_order 控制候选顺序。
CREATE TABLE IF NOT EXISTS quick_commands (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    title       TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    template    TEXT NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1,
    sort_order  INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_quick_commands_name ON quick_commands(name);
