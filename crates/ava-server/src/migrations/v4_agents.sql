-- v4: 智能体广场（agents）表，统一存于 user.db
-- 子智能体模型：结构化字段（name/role/background/traits）+ 领域 + 头像 + 技能/工具。
-- source: builtin（内置，不可删除）/ user（用户自定义）/ project（项目级，预留）。

CREATE TABLE IF NOT EXISTS agents (
    id          TEXT PRIMARY KEY,
    agent_type  TEXT NOT NULL UNIQUE,
    agent_name  TEXT NOT NULL,
    agent_role  TEXT NOT NULL,
    agent_background TEXT NOT NULL,
    traits      TEXT NOT NULL DEFAULT '[]',   -- JSON 数组
    domain      TEXT,
    avatar      TEXT,
    skills      TEXT NOT NULL DEFAULT '[]',   -- JSON 数组
    tools       TEXT NOT NULL DEFAULT '[]',   -- JSON 数组
    when_to_use TEXT,
    source      TEXT NOT NULL DEFAULT 'user', -- builtin / user / project
    created_at  TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
