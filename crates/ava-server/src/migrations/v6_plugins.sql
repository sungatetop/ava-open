-- v6: 插件（plugins）表，统一存于 user.db
-- 插件注册表：以 id 为主键（幂等），name 唯一（安装目录名）。

-- 插件注册表
CREATE TABLE IF NOT EXISTS plugins (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL UNIQUE,
    version      TEXT NOT NULL,
    display_name TEXT,
    description  TEXT,
    icon         TEXT,
    author       TEXT,
    license      TEXT,
    homepage     TEXT,
    repository   TEXT,
    keywords     TEXT,                       -- JSON 数组
    scope        TEXT NOT NULL DEFAULT 'global',
    enabled      INTEGER NOT NULL DEFAULT 0,
    install_path TEXT NOT NULL,
    components   TEXT NOT NULL DEFAULT '{}', -- JSON（PluginComponents）
    installed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- 插件运行时状态（MCP server 等）
CREATE TABLE IF NOT EXISTS plugin_runtime_state (
    plugin_id           TEXT NOT NULL,
    runtime_server_name TEXT NOT NULL,
    running             INTEGER NOT NULL DEFAULT 0,
    error               TEXT,
    tools_count         INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (plugin_id, runtime_server_name),
    FOREIGN KEY (plugin_id) REFERENCES plugins(id) ON DELETE CASCADE
);

-- 插件配置（configSchema 对应）
CREATE TABLE IF NOT EXISTS plugin_configs (
    plugin_id TEXT NOT NULL,
    key       TEXT NOT NULL,
    value     TEXT NOT NULL,
    PRIMARY KEY (plugin_id, key),
    FOREIGN KEY (plugin_id) REFERENCES plugins(id) ON DELETE CASCADE
);
