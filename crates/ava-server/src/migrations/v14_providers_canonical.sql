-- v14: providers 表重建瘦身（可维护常量表定型）。
-- v13 已把 models JSON 平移至 models 表；本迁移删除死列：
-- - model_prefixes：路由早已依赖精确模型名（provider:model），前缀映射已死；
-- - is_default：默认对话模型以单一字符串存 settings 表，per-provider 标记已死；
-- - models JSON：模型单源于 models 表，本列不再有任何读方。
-- 保留 name / display_name / base_url / protocol / builtin / created_at / updated_at。
-- 回滚边界（impl-plan §2.3）：models JSON 列删除后不可回滚到旧读路径，需从 models 表反推。

CREATE TABLE providers_canonical (
    name TEXT PRIMARY KEY,
    display_name TEXT NOT NULL DEFAULT '',
    base_url TEXT NOT NULL DEFAULT '',
    protocol TEXT,
    builtin INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

INSERT INTO providers_canonical (name, display_name, base_url, protocol, builtin, created_at, updated_at)
SELECT name, display_name, base_url, protocol, builtin, created_at, CURRENT_TIMESTAMP
FROM providers;

DROP TABLE providers;
ALTER TABLE providers_canonical RENAME TO providers;
