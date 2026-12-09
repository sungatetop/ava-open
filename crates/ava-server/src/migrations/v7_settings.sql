-- v7: 通用键值设置表（对齐 openworker prefs.json 的单一 default_model 设计）。
-- 默认对话模型以单一字符串（`provider:model` 格式）持久化于此，替代 per-provider is_default 标记。

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
