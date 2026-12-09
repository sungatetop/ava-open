-- v10: 创作模块不再维护供应商/模型（统一由模型引擎模块管理）
--
-- 创作供应商统一存于 `providers` 表（v9 已回填）；创作模型统一存于 `providers.models`
-- （由 sync_models 刷新、创作侧只读）。历史独立的 `creative_providers` / `creative_models`
-- 表不再读写，此处删除。注意先删子表 `creative_models`（其外键引用 `creative_providers`），
-- 再删父表 `creative_providers`。

DROP TABLE IF EXISTS creative_models;
DROP TABLE IF EXISTS creative_providers;
